#include "open_desktop/tools_media_abi_v1.h"
#include <assert.h>
#include <fcntl.h>
#include <pthread.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

_Static_assert(sizeof(od_tools_media_metadata_v1) == 288, "metadata size");
_Static_assert(_Alignof(od_tools_media_metadata_v1) == 8, "metadata alignment");
_Static_assert(offsetof(od_tools_media_metadata_v1, struct_size) == 0, "size offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, flags) == 4, "flags offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, image_size_bytes) == 8, "image size offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, release_len) == 16, "release length offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, reserved0) == 20, "reserved offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, release) == 24, "release offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, image_sha256) == 152, "image digest offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, clipboard_bridge_sha256) == 184, "clipboard offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, guest_agent_sha256) == 216, "agent offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, installer_sha256) == 248, "installer offset");
_Static_assert(offsetof(od_tools_media_metadata_v1, reserved1) == 280, "reserved offset");

static uint64_t shared_token;
static void *release_thread(void *unused) {
    (void)unused;
    return (void *)(uintptr_t)(od_tools_media_release_v1(shared_token) + 1);
}
static void failed(int fd, od_tools_media_metadata_v1 *m, uint32_t expected) {
    uint64_t out = 123;
    assert(od_tools_media_prepare_v1(fd, m, &out) == expected);
    assert(out == 0);
}
int main(int argc, char **argv) {
    assert(argc == 7);
    FILE *input = fopen(argv[2], "rb"); assert(input);
    od_tools_media_metadata_v1 m; assert(fread(&m, 1, sizeof(m), input) == sizeof(m)); fclose(input);
    assert(od_tools_media_abi_version() == OD_TOOLS_MEDIA_ABI_VERSION_V1);
    int fd = open(argv[1], O_RDONLY); assert(fd >= 0);
    uint64_t out = 123;
    assert(od_tools_media_prepare_v1(fd, NULL, &out) == OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1 && out == 123);
    assert(od_tools_media_prepare_v1(fd, &m, NULL) == OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    assert(od_tools_media_prepare_v1(fd, (void *)((uintptr_t)&m + 1), &out) == OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1 && out == 123);
    assert(od_tools_media_prepare_v1(fd, &m, (uint64_t *)&m) == OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    assert(od_tools_media_prepare_v1(fd, &m, (void *)((uintptr_t)&out + 1)) == OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1 && out == 123);
    assert(od_tools_media_prepare_v1(fd, (void *)(UINTPTR_MAX - 7), &out) == OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1 && out == 123);
    od_tools_media_metadata_v1 bad = m;
    bad.struct_size = 289; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.flags = 1; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.reserved0 = 1; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.reserved1[7] = 1; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.release_len = 0; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.release_len = 129; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.release_len = 1; memset(bad.release, 0, 128); bad.release[0] = '.'; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.release_len = 2; memset(bad.release, 0, 128); bad.release[0] = '.'; bad.release[1] = '.'; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.release_len = 128; memset(bad.release, 'a', 128); failed(INT32_MAX, &bad, OD_TOOLS_MEDIA_IO_ERROR_V1);
    bad = m; bad.release[0] = '/'; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.release[127] = 1; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.image_size_bytes = 0; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.image_size_bytes = OD_TOOLS_MEDIA_MAX_IMAGE_BYTES_V1 + 512; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    bad = m; bad.image_size_bytes++; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    failed(-1, &m, OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1);
    failed(INT32_MAX, &m, OD_TOOLS_MEDIA_IO_ERROR_V1);
    int writable = open(argv[1], O_RDWR); assert(writable >= 0);
    failed(writable, &m, OD_TOOLS_MEDIA_NOT_READ_ONLY_V1); close(writable);
    writable = open(argv[1], O_WRONLY); assert(writable >= 0);
    failed(writable, &m, OD_TOOLS_MEDIA_NOT_READ_ONLY_V1); close(writable);
    int fifo = open(argv[4], O_RDONLY | O_NONBLOCK); assert(fifo >= 0);
    failed(fifo, &m, OD_TOOLS_MEDIA_NOT_REGULAR_FILE_V1); close(fifo);
    int empty = open(argv[5], O_RDONLY); assert(empty >= 0);
    failed(empty, &m, OD_TOOLS_MEDIA_INVALID_IMAGE_V1); close(empty);
    int unaligned = open(argv[6], O_RDONLY); assert(unaligned >= 0);
    failed(unaligned, &m, OD_TOOLS_MEDIA_INVALID_IMAGE_V1); close(unaligned);
    int oversized = open(argv[3], O_RDONLY); assert(oversized >= 0);
    failed(oversized, &m, OD_TOOLS_MEDIA_TOO_LARGE_V1); close(oversized);
    int dir = open("/", O_RDONLY); assert(dir >= 0);
    failed(dir, &m, OD_TOOLS_MEDIA_NOT_REGULAR_FILE_V1); close(dir);
    bad = m; bad.image_sha256[0] ^= 1; failed(fd, &bad, OD_TOOLS_MEDIA_IMAGE_HASH_MISMATCH_V1);
    bad = m; bad.clipboard_bridge_sha256[0] ^= 1; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_IMAGE_V1);
    bad = m; bad.guest_agent_sha256[0] ^= 1; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_IMAGE_V1);
    bad = m; bad.installer_sha256[0] ^= 1; failed(fd, &bad, OD_TOOLS_MEDIA_INVALID_IMAGE_V1);
    bad = m; bad.image_size_bytes += 512; failed(fd, &bad, OD_TOOLS_MEDIA_SIZE_MISMATCH_V1);
    char backup[4096];
    assert(snprintf(backup, sizeof(backup), "%s.saved", argv[1]) > 0);
    assert(rename(argv[1], backup) == 0);
    int replacement = open(argv[1], O_WRONLY | O_CREAT | O_EXCL, 0600); assert(replacement >= 0); close(replacement);
    assert(lseek(fd, 17, SEEK_SET) == 17);
    assert(od_tools_media_prepare_v1(fd, &m, &out) == OD_TOOLS_MEDIA_OK_V1 && out != 0);
    assert(lseek(fd, 0, SEEK_CUR) == 17);
    assert(unlink(argv[1]) == 0); assert(rename(backup, argv[1]) == 0);
    failed(fd, &m, OD_TOOLS_MEDIA_BUSY_V1);
    assert(od_tools_media_release_v1(out + 1) == OD_TOOLS_MEDIA_INVALID_HANDLE_V1);
    shared_token = out;
    pthread_t a, b; assert(!pthread_create(&a, NULL, release_thread, NULL)); assert(!pthread_create(&b, NULL, release_thread, NULL));
    void *ra, *rb; assert(!pthread_join(a, &ra)); assert(!pthread_join(b, &rb));
    assert(((uintptr_t)ra == 1 && (uintptr_t)rb == 11) || ((uintptr_t)ra == 11 && (uintptr_t)rb == 1));
    assert(od_tools_media_release_v1(out) == OD_TOOLS_MEDIA_INVALID_HANDLE_V1);
    uint64_t next = 0; assert(od_tools_media_prepare_v1(fd, &m, &next) == OD_TOOLS_MEDIA_OK_V1 && next > out);
    assert(od_tools_media_release_v1(out) == OD_TOOLS_MEDIA_INVALID_HANDLE_V1);
    writable = open(argv[1], O_WRONLY); assert(writable >= 0);
    unsigned char changed; assert(lseek(fd, 0, SEEK_SET) == 0); assert(read(fd, &changed, 1) == 1);
    changed ^= 1; assert(write(writable, &changed, 1) == 1); close(writable);
    assert(od_tools_media_release_v1(next) == OD_TOOLS_MEDIA_OK_V1);
    failed(fd, &m, OD_TOOLS_MEDIA_IMAGE_HASH_MISMATCH_V1);
    assert(fcntl(fd, F_GETFD) >= 0); close(fd);
    puts("tools media ABI smoke: OK");
    return 0;
}
