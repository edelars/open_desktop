#include <CommonCrypto/CommonDigest.h>
#include <IOSurface/IOSurface.h>
#include <dispatch/dispatch.h>
#include <mach/mach.h>
#include <xpc/xpc.h>

#include <errno.h>
#include <inttypes.h>
#include <signal.h>
#include <stdbool.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/wait.h>

#define TIMEOUT_SECONDS 12

static char service_name[256];
static xpc_endpoint_t broker_endpoint;
static xpc_connection_t broker_listener;
static xpc_connection_t anon_connection;
static xpc_connection_t receiver_peer;
static xpc_connection_t direct_connection;
static IOSurfaceRef imported_surface;
static mach_port_t imported_port = MACH_PORT_NULL;
static IOSurfaceRef producer_surface;
static mach_port_t producer_port = MACH_PORT_NULL;
static uint64_t producer_surface_creates, producer_surface_releases;
static uint64_t producer_right_creates, producer_right_releases;
static uint64_t receiver_imports, receiver_surface_releases;
static uint64_t receiver_right_copies, receiver_right_releases;
static dispatch_semaphore_t broker_ready;
static int broker_ready_flag;
static _Atomic bool failed;
static _Atomic bool expected_close;
static const char *role;

static void fail(const char *stage, const char *why) {
    fprintf(stderr, "FAIL stage=%s reason=%s\n", stage, why);
    fflush(stderr);
    atomic_store(&failed, true);
}

static bool wait_sem(dispatch_semaphore_t sem) {
    return dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, TIMEOUT_SECONDS * NSEC_PER_SEC)) == 0;
}

static bool release_send_right(mach_port_t port, const char *stage, uint64_t *counter) {
    kern_return_t result = mach_port_deallocate(mach_task_self(), port);
    if (result != KERN_SUCCESS) {
        char reason[128]; snprintf(reason, sizeof(reason), "mach_port_deallocate returned %d", result);
        fail(stage, reason);
        return false;
    }
    (*counter)++;
    return true;
}

static xpc_object_t request(xpc_connection_t conn, xpc_object_t message) {
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    __block xpc_object_t reply = NULL;
    xpc_connection_send_message_with_reply(conn, message, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(xpc_object_t response) {
        reply = xpc_retain(response);
        if (xpc_get_type(response) == XPC_TYPE_DICTIONARY &&
            xpc_dictionary_get_bool(response, "ok") &&
            xpc_dictionary_get_string(response, "op") &&
            strcmp(xpc_dictionary_get_string(response, "op"), "QUIT_ACK") == 0) {
            atomic_store(&expected_close, true);
        }
        dispatch_semaphore_signal(sem);
    });
    if (!wait_sem(sem)) return NULL;
    return reply;
}

static xpc_connection_t connect_service(void) {
    xpc_connection_t conn = xpc_connection_create_mach_service(service_name, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), 0);
    xpc_connection_set_event_handler(conn, ^(xpc_object_t event) {
        if (xpc_get_type(event) == XPC_TYPE_ERROR) fprintf(stderr, "XPC_ERROR service=%s error=%s\n", service_name, xpc_copy_description(event));
    });
    xpc_connection_activate(conn);
    return conn;
}

static void broker_handle_connection(xpc_connection_t peer) {
    xpc_connection_set_event_handler(peer, ^(xpc_object_t event) {
        if (xpc_get_type(event) == XPC_TYPE_ERROR) return;
        if (xpc_get_type(event) != XPC_TYPE_DICTIONARY) return;
        const char *op = xpc_dictionary_get_string(event, "op");
        xpc_object_t reply = xpc_dictionary_create_reply(event);
        if (op && strcmp(op, "REGISTER") == 0) {
            xpc_object_t ep = xpc_dictionary_get_value(event, "endpoint");
            if (ep && xpc_get_type(ep) == XPC_TYPE_ENDPOINT) {
                if (broker_endpoint) xpc_release(broker_endpoint);
                broker_endpoint = xpc_retain(ep);
                xpc_dictionary_set_bool(reply, "ok", true);
                broker_ready_flag = 1;
                dispatch_semaphore_signal(broker_ready);
            } else xpc_dictionary_set_bool(reply, "ok", false);
        } else if (op && strcmp(op, "GET") == 0) {
            if (broker_endpoint) {
                xpc_dictionary_set_value(reply, "endpoint", broker_endpoint);
                xpc_dictionary_set_bool(reply, "ok", true);
            } else xpc_dictionary_set_bool(reply, "ok", false);
        } else xpc_dictionary_set_bool(reply, "ok", false);
        xpc_connection_send_message(peer, reply);
        xpc_release(reply);
    });
    xpc_connection_activate(peer);
}

static void surface_hash(IOSurfaceRef surface, char out[65]) {
    IOSurfaceLock(surface, kIOSurfaceLockReadOnly, NULL);
    const uint8_t *bytes = IOSurfaceGetBaseAddress(surface);
    size_t size = IOSurfaceGetBytesPerRow(surface) * IOSurfaceGetHeight(surface);
    uint8_t digest[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(bytes, (CC_LONG)size, digest);
    IOSurfaceUnlock(surface, kIOSurfaceLockReadOnly, NULL);
    for (size_t i = 0; i < sizeof(digest); ++i) snprintf(out + i * 2, 3, "%02x", digest[i]);
}

static void fill_surface(IOSurfaceRef surface, uint8_t generation) {
    IOSurfaceLock(surface, 0, NULL);
    uint8_t *p = IOSurfaceGetBaseAddress(surface);
    const size_t rows = IOSurfaceGetBytesPerRow(surface);
    for (size_t y = 0; y < 64; ++y) {
        for (size_t x = 0; x < 64; ++x) {
            uint8_t *pixel = p + y * rows + x * 4;
            pixel[0] = (uint8_t)(x + generation * 17);
            pixel[1] = (uint8_t)(y + generation * 31);
            pixel[2] = (uint8_t)(x ^ y ^ generation * 47);
            pixel[3] = 255;
        }
    }
    IOSurfaceUnlock(surface, 0, NULL);
}

static IOSurfaceRef make_surface(void) {
    CFMutableDictionaryRef props = CFDictionaryCreateMutable(kCFAllocatorDefault, 0,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    int32_t width = 64, height = 64, bpe = 4, row = 256;
    int32_t format = (int32_t)'BGRA';
    CFNumberRef width_n = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &width);
    CFNumberRef height_n = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &height);
    CFNumberRef bpe_n = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &bpe);
    CFNumberRef row_n = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &row);
    CFNumberRef format_n = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &format);
    CFDictionarySetValue(props, kIOSurfaceWidth, width_n);
    CFDictionarySetValue(props, kIOSurfaceHeight, height_n);
    CFDictionarySetValue(props, kIOSurfaceBytesPerElement, bpe_n);
    CFDictionarySetValue(props, kIOSurfaceBytesPerRow, row_n);
    CFDictionarySetValue(props, kIOSurfacePixelFormat, format_n);
    IOSurfaceRef surface = IOSurfaceCreate(props);
    CFRelease(width_n); CFRelease(height_n); CFRelease(bpe_n); CFRelease(row_n); CFRelease(format_n);
    CFRelease(props);
    return surface;
}

static void receiver_message(xpc_object_t event) {
    const char *op = xpc_dictionary_get_string(event, "op");
    xpc_object_t reply = xpc_dictionary_create_reply(event);
    if (!op) { xpc_dictionary_set_bool(reply, "ok", false); goto done; }
    if (strcmp(op, "PING") == 0) {
        xpc_dictionary_set_string(reply, "op", "PONG");
        xpc_dictionary_set_bool(reply, "ok", true);
        xpc_dictionary_set_int64(reply, "pid", getpid());
        xpc_dictionary_set_int64(reply, "uid", getuid());
    } else if (strcmp(op, "PUBLISH") == 0) {
        int64_t gen = xpc_dictionary_get_int64(event, "generation");
        mach_port_t port = xpc_dictionary_copy_mach_send(event, "surface_port");
        IOSurfaceRef surface = port != MACH_PORT_NULL ? IOSurfaceLookupFromMachPort(port) : NULL;
        if (!surface || IOSurfaceGetWidth(surface) != 64 || IOSurfaceGetHeight(surface) != 64 || IOSurfaceGetPixelFormat(surface) != 'BGRA') {
            if (surface) CFRelease(surface);
            if (port != MACH_PORT_NULL) release_send_right(port, "receiver_import_right_release", &receiver_right_releases);
            fail("receiver_import", "invalid port or surface properties");
            xpc_dictionary_set_bool(reply, "ok", false);
        } else {
            if (imported_surface) { CFRelease(imported_surface); receiver_surface_releases++; }
            if (imported_port != MACH_PORT_NULL) release_send_right(imported_port, "receiver_old_right_release", &receiver_right_releases);
            imported_surface = surface;
            imported_port = port;
            receiver_imports++; receiver_right_copies++;
            char sum[65]; surface_hash(surface, sum);
            xpc_dictionary_set_string(reply, "checksum", sum);
            xpc_dictionary_set_int64(reply, "generation", gen);
            xpc_dictionary_set_bool(reply, "ok", true);
            xpc_dictionary_set_string(reply, "op", gen == 1 ? "RELEASE" : "HELD");
        }
    } else if (strcmp(op, "PRODUCER_RELEASED") == 0) {
        char sum[65]; surface_hash(imported_surface, sum);
        xpc_dictionary_set_string(reply, "checksum", sum);
        xpc_dictionary_set_int64(reply, "generation", 2);
        xpc_dictionary_set_bool(reply, "ok", true);
        xpc_dictionary_set_string(reply, "op", "RELEASE");
        if (imported_surface) { CFRelease(imported_surface); imported_surface = NULL; receiver_surface_releases++; }
        if (imported_port != MACH_PORT_NULL) { release_send_right(imported_port, "receiver_right_release", &receiver_right_releases); imported_port = MACH_PORT_NULL; }
    } else if (strcmp(op, "QUIT") == 0) {
        xpc_dictionary_set_bool(reply, "ok", true);
        xpc_dictionary_set_string(reply, "op", "QUIT_ACK");
        fprintf(stdout, "OWNERSHIP receiver_imports=%" PRIu64 " receiver_iosurface_releases=%" PRIu64 " receiver_send_right_copies=%" PRIu64 " receiver_send_right_deallocations=%" PRIu64 "\n", receiver_imports, receiver_surface_releases, receiver_right_copies, receiver_right_releases);
    } else xpc_dictionary_set_bool(reply, "ok", false);
done:
    xpc_connection_send_message(receiver_peer, reply);
    xpc_release(reply);
    if (op && strcmp(op, "QUIT") == 0) dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 200 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{ exit(0); });
}

static int run_broker(void) {
    broker_ready = dispatch_semaphore_create(0);
    broker_listener = xpc_connection_create_mach_service(service_name, dispatch_get_main_queue(), XPC_CONNECTION_MACH_SERVICE_LISTENER);
    xpc_connection_set_event_handler(broker_listener, ^(xpc_object_t event) {
        if (xpc_get_type(event) == XPC_TYPE_CONNECTION) broker_handle_connection((xpc_connection_t)event);
    });
    xpc_connection_activate(broker_listener);
    dispatch_main();
    return 0;
}

static int run_receiver(void) {
    fprintf(stdout, "ROLE receiver pid=%d uid=%d\n", getpid(), getuid()); fflush(stdout);
    // A connection without a service name is an anonymous XPC endpoint.
    anon_connection = xpc_connection_create(NULL, dispatch_get_main_queue());
    xpc_connection_set_event_handler(anon_connection, ^(xpc_object_t event) {
        if (xpc_get_type(event) == XPC_TYPE_CONNECTION) {
            receiver_peer = (xpc_connection_t)event;
            xpc_retain(receiver_peer);
            xpc_connection_set_event_handler(receiver_peer, ^(xpc_object_t message) {
                if (xpc_get_type(message) == XPC_TYPE_DICTIONARY) receiver_message(message);
                else if (xpc_get_type(message) == XPC_TYPE_ERROR) fprintf(stderr, "RECEIVER_PEER_ERROR %s\n", xpc_copy_description(message));
            });
            xpc_connection_activate(receiver_peer);
        } else if (xpc_get_type(event) == XPC_TYPE_ERROR) fprintf(stderr, "ANON_LISTENER_ERROR %s\n", xpc_copy_description(event));
    });
    xpc_endpoint_t endpoint = xpc_endpoint_create(anon_connection);
    xpc_connection_activate(anon_connection);
    xpc_connection_t broker = connect_service();
    xpc_object_t reg = xpc_dictionary_create(NULL, NULL, 0);
    xpc_dictionary_set_string(reg, "op", "REGISTER");
    xpc_dictionary_set_value(reg, "endpoint", endpoint);
    xpc_object_t response = request(broker, reg);
    bool ok = response && xpc_dictionary_get_bool(response, "ok");
    if (response) xpc_release(response);
    xpc_release(reg); xpc_release(endpoint);
    if (!ok) { fail("endpoint_register", "broker rejected endpoint"); return 2; }
    dispatch_main();
    return 3;
}

static bool expect_reply(xpc_object_t reply, const char *op, int64_t gen, const char *checksum) {
    const char *got = reply ? xpc_dictionary_get_string(reply, "op") : NULL;
    return reply && got && strcmp(got, op) == 0 && xpc_dictionary_get_bool(reply, "ok") &&
        (gen == 0 || xpc_dictionary_get_int64(reply, "generation") == gen) &&
        (checksum == NULL || (xpc_dictionary_get_string(reply, "checksum") && strcmp(xpc_dictionary_get_string(reply, "checksum"), checksum) == 0));
}

static int run_producer(const char *receiver_path) {
    fprintf(stdout, "ROLE producer pid=%d uid=%d\n", getpid(), getuid()); fflush(stdout);
    pid_t child = fork();
    if (child == 0) { execl(receiver_path, receiver_path, "receiver", service_name, NULL); _exit(127); }
    if (child < 0) { fail("spawn_receiver", strerror(errno)); return 2; }
    fprintf(stdout, "ROLE child_pid=%d\n", child); fflush(stdout);
    xpc_connection_t broker = connect_service();
    xpc_object_t endpoint = NULL;
    for (int i = 0; i < TIMEOUT_SECONDS && !endpoint; ++i) {
        xpc_object_t get = xpc_dictionary_create(NULL, NULL, 0); xpc_dictionary_set_string(get, "op", "GET");
        xpc_object_t reply = request(broker, get);
        if (reply && xpc_dictionary_get_bool(reply, "ok")) endpoint = xpc_retain(xpc_dictionary_get_value(reply, "endpoint"));
        if (reply) xpc_release(reply); xpc_release(get);
        if (!endpoint) usleep(150000);
    }
    if (!endpoint) { fail("endpoint_get", "timeout waiting for receiver endpoint"); kill(child, SIGKILL); return 2; }
    direct_connection = xpc_connection_create_from_endpoint((xpc_endpoint_t)endpoint);
    xpc_release(endpoint);
    xpc_connection_set_event_handler(direct_connection, ^(xpc_object_t event) { if (xpc_get_type(event) == XPC_TYPE_ERROR && !atomic_load(&expected_close)) fail("direct_connection", "endpoint invalidated"); });
    xpc_connection_activate(direct_connection);
    xpc_object_t ping = xpc_dictionary_create(NULL, NULL, 0); xpc_dictionary_set_string(ping, "op", "PING");
    xpc_object_t pong = request(direct_connection, ping);
    if (!expect_reply(pong, "PONG", 0, NULL) || xpc_dictionary_get_int64(pong, "pid") == getpid() || xpc_dictionary_get_int64(pong, "uid") != getuid()) fail("ping_pong", "peer identity mismatch");
    fprintf(stdout, "STAGE ping_pong=%s peer_pid=%lld peer_uid=%lld\n", atomic_load(&failed) ? "FAIL" : "PASS", (long long)(pong ? xpc_dictionary_get_int64(pong, "pid") : -1), (long long)(pong ? xpc_dictionary_get_int64(pong, "uid") : -1));
    if (pong) xpc_release(pong); xpc_release(ping);
    if (atomic_load(&failed)) { kill(child, SIGKILL); return 2; }

    producer_surface = make_surface();
    if (!producer_surface || IOSurfaceGetBytesPerRow(producer_surface) != 256) { fail("surface_create", "64x64 BGRA surface allocation failed"); kill(child, SIGKILL); return 2; }
    producer_surface_creates++;
    producer_port = IOSurfaceCreateMachPort(producer_surface);
    if (producer_port == MACH_PORT_NULL) { fail("mach_port_create", "IOSurfaceCreateMachPort failed"); kill(child, SIGKILL); return 2; }
    producer_right_creates++;
    char checksums[2][65] = {{0}};
    for (int gen = 1; gen <= 2; ++gen) {
        fill_surface(producer_surface, (uint8_t)gen);
        surface_hash(producer_surface, checksums[gen - 1]);
        fprintf(stdout, "STAGE publish_begin generation=%d checksum=%s\n", gen, checksums[gen - 1]);
        xpc_object_t pub = xpc_dictionary_create(NULL, NULL, 0);
        xpc_dictionary_set_string(pub, "op", "PUBLISH"); xpc_dictionary_set_int64(pub, "generation", gen);
        xpc_dictionary_set_mach_send(pub, "surface_port", producer_port);
        xpc_object_t ack = request(direct_connection, pub); xpc_release(pub);
        fprintf(stdout, "STAGE publish_reply generation=%d received=%d\n", gen, ack != NULL);
        const char *expected_op = gen == 1 ? "RELEASE" : "HELD";
        if (!expect_reply(ack, expected_op, gen, checksums[gen - 1])) fail("publish", "receiver checksum/generation mismatch");
        fprintf(stdout, "STAGE generation=%d checksum=%s receiver=%s ack=%s\n", gen, checksums[gen - 1], ack ? xpc_dictionary_get_string(ack, "checksum") : "missing", atomic_load(&failed) ? "FAIL" : expected_op);
        if (ack) xpc_release(ack);
        if (atomic_load(&failed)) { kill(child, SIGKILL); return 2; }
    }
    CFRelease(producer_surface); producer_surface = NULL; producer_surface_releases++;
    release_send_right(producer_port, "producer_right_release", &producer_right_releases); producer_port = MACH_PORT_NULL;
    xpc_object_t rel = xpc_dictionary_create(NULL, NULL, 0); xpc_dictionary_set_string(rel, "op", "PRODUCER_RELEASED");
    xpc_object_t held = request(direct_connection, rel); xpc_release(rel);
    if (!expect_reply(held, "RELEASE", 2, checksums[1])) fail("held_lifetime", "receiver could not read after producer release");
    fprintf(stdout, "STAGE producer_refs_released receiver_ref_verified=%s final_checksum=%s\n", atomic_load(&failed) ? "FAIL" : "PASS", held ? xpc_dictionary_get_string(held, "checksum") : "missing");
    if (held) xpc_release(held);
    xpc_object_t quit = xpc_dictionary_create(NULL, NULL, 0); xpc_dictionary_set_string(quit, "op", "QUIT");
    xpc_object_t qa = request(direct_connection, quit); xpc_release(quit);
    bool quit_ok = expect_reply(qa, "QUIT_ACK", 0, NULL);
    if (!quit_ok) fail("quit_ack", "receiver quit acknowledgement missing or invalid");
    if (qa) xpc_release(qa);
    fprintf(stdout, "STAGE quit_ack=%s\n", quit_ok ? "PASS" : "FAIL");
    fprintf(stdout, "OWNERSHIP producer_surface_creates=%" PRIu64 " producer_surface_releases=%" PRIu64 " producer_send_right_creates=%" PRIu64 " producer_send_right_deallocations=%" PRIu64 "\n", producer_surface_creates, producer_surface_releases, producer_right_creates, producer_right_releases);
    int status = 0; waitpid(child, &status, 0);
    fprintf(stdout, "STAGE receiver_exit status=%d\n", status);
    return atomic_load(&failed) || !WIFEXITED(status) || WEXITSTATUS(status) != 0 ? 2 : 0;
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    setvbuf(stderr, NULL, _IONBF, 0);
    if (argc < 3) return 64;
    role = argv[1]; snprintf(service_name, sizeof(service_name), "%s", argv[2]);
    if (strcmp(role, "broker") == 0) return run_broker();
    if (strcmp(role, "receiver") == 0) return run_receiver();
    if (strcmp(role, "producer") == 0 && argc >= 4) return run_producer(argv[3]);
    return 64;
}
