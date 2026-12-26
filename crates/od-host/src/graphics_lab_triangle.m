#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <dispatch/dispatch.h>
#include <limits.h>
#include <stdio.h>
#include "graphics_lab_triangle.h"
#include "graphics_lab_metal_internal.h"

static const uint32_t ODTriangleWidth = 800;
static const uint32_t ODTriangleHeight = 600;
static const size_t ODTriangleOutputBytes = 800u * 600u * 4u;

enum { ODTriangleOK = 0, ODTriangleInvalid = 1, ODTriangleUnavailable = 2,
       ODTriangleNoMemory = 3, ODTriangleCompile = 13, ODTriangleTimeout = 15,
       ODTriangleDeviceLost = 16 };

typedef ODGraphicsLabMetalShaderEntry ODTriangleShaderEntry;
typedef ODGraphicsLabMetalPipelineEntry ODTrianglePipelineEntry;

@interface ODTriangleSession : NSObject
@property(nonatomic, strong) id<MTLDevice> device;
@property(nonatomic, strong) id<MTLCommandQueue> queue;
@property(nonatomic, strong) id<MTLSharedEvent> event;
@property(nonatomic, strong) MTLSharedEventListener *listener;
@property(nonatomic, strong) id<MTLTexture> target;
@property(nonatomic, strong) ODTriangleShaderEntry *vertexCache;
@property(nonatomic, strong) ODTriangleShaderEntry *fragmentCache;
@property(nonatomic, strong) ODTrianglePipelineEntry *pipelineCache;
@property(nonatomic) uint32_t vertexCompileCount;
@property(nonatomic) uint32_t fragmentCompileCount;
@property(nonatomic) uint32_t pipelineCreateCount;
@property(nonatomic) BOOL lost;
@property(nonatomic) uint32_t nextWaitFaultMaskForTest;
@property(nonatomic) uint32_t lastCommittedWaitFaultMaskForTest;
@end
@implementation ODTriangleSession
@end

static ODTriangleSession *ODTriangleContext(od_graphics_lab_triangle_session *handle) {
    return handle == NULL ? nil : (__bridge ODTriangleSession *)handle;
}

static void ODTriangleFacts(ODTriangleSession *session, od_graphics_lab_triangle_facts *facts,
                            uint64_t eventValue, BOOL completed) {
    if (facts == NULL) return;
    facts->event_value = eventValue;
    facts->command_completed = completed ? 1 : 0;
    facts->vertex_compile_count = session.vertexCompileCount;
    facts->fragment_compile_count = session.fragmentCompileCount;
    facts->pipeline_create_count = session.pipelineCreateCount;
}

static void ODTriangleMarkLost(ODTriangleSession *session) {
    session.lost = YES;
    session.vertexCache = nil;
    session.fragmentCache = nil;
    session.pipelineCache = nil;
}

static void ODTriangleLogError(const char *phase, NSError *error) {
    if (error != nil) fprintf(stderr, "graphics-lab triangle Metal %s failed: %s\n", phase,
                              error.localizedDescription.UTF8String ?: "unknown Metal error");
    else fprintf(stderr, "graphics-lab triangle Metal %s failed\n", phase);
}

static NSData *ODData(const uint8_t *bytes, size_t length) {
    if (bytes == NULL || length == 0 || length > 65536) return nil;
    return [NSData dataWithBytes:bytes length:length];
}

static ODTriangleShaderEntry *ODCompileShader(ODTriangleSession *session, NSData *tokens,
                                               NSData *msl, uint64_t hint, BOOL vertex,
                                               NSError **outError) {
    ODTriangleShaderEntry *cached = vertex ? session.vertexCache : session.fragmentCache;
    BOOL compiled = NO;
    ODGraphicsLabMetalPreparationStatus preparation = ODGraphicsLabMetalPreparationOK;
    ODTriangleShaderEntry *entry = ODGraphicsLabMetalCompileShader(
        session.device, tokens, msl, hint, vertex ? 3 : 4, cached, nil, &compiled, &preparation, outError);
    if (entry == nil) {
        ODTriangleLogError(vertex ? "vertex shader compile" : "pixel shader compile", *outError);
        return nil;
    }
    if (vertex) { session.vertexCache = entry; if (compiled) session.vertexCompileCount++; }
    else { session.fragmentCache = entry; if (compiled) session.fragmentCompileCount++; }
    return entry;
}

static id<MTLRenderPipelineState> ODPipeline(ODTriangleSession *session,
    ODTriangleShaderEntry *vertex, ODTriangleShaderEntry *fragment,
    uint64_t vertexHint, uint64_t fragmentHint, uint64_t pipelineHint,
    BOOL clockwiseFront, NSError **outError) {
    BOOL created = NO;
    ODGraphicsLabMetalPreparationStatus preparation = ODGraphicsLabMetalPreparationOK;
    ODTrianglePipelineEntry *entry = ODGraphicsLabMetalCreatePipeline(
        session.device, vertex, fragment, vertexHint, fragmentHint, pipelineHint,
        clockwiseFront, session.pipelineCache, nil, &created, &preparation, outError);
    if (entry == nil) { ODTriangleLogError("pipeline creation", *outError); return nil; }
    session.pipelineCache = entry;
    if (created) session.pipelineCreateCount++;
    return entry.state;
}

static int32_t ODWait(ODTriangleSession *session, id<MTLCommandBuffer> commandBuffer,
                      uint64_t fence, dispatch_time_t deadline) {
    dispatch_semaphore_t completion = dispatch_semaphore_create(0);
    dispatch_semaphore_t event = dispatch_semaphore_create(0);
    uint32_t faultMask = session.nextWaitFaultMaskForTest;
    session.nextWaitFaultMaskForTest = 0;
    __strong ODTriangleSession *retainedSession = session;
    __block BOOL completedSuccessfully = NO;
    [commandBuffer addCompletedHandler:^(id<MTLCommandBuffer> finished) {
        completedSuccessfully = finished.status == MTLCommandBufferStatusCompleted;
        if ((faultMask & 1u) == 0) dispatch_semaphore_signal(completion);
        (void)retainedSession;
    }];
    [session.event notifyListener:session.listener atValue:fence block:^(id<MTLSharedEvent> sharedEvent, uint64_t value) {
        (void)sharedEvent;
        (void)value;
        if ((faultMask & 2u) == 0) dispatch_semaphore_signal(event);
    }];
    [commandBuffer commit];
    session.lastCommittedWaitFaultMaskForTest = faultMask;
    if (dispatch_semaphore_wait(completion, deadline) != 0) return ODTriangleTimeout;
    if (!completedSuccessfully) return ODTriangleDeviceLost;
    if (dispatch_semaphore_wait(event, deadline) != 0 || session.event.signaledValue < fence) return ODTriangleTimeout;
    return ODTriangleOK;
}

int32_t od_graphics_lab_triangle_create(od_graphics_lab_triangle_session **outSession) {
    if (outSession == NULL) return ODTriangleInvalid;
    *outSession = NULL;
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    if (device == nil) return ODTriangleUnavailable;
    id<MTLCommandQueue> queue = [device newCommandQueue];
    id<MTLSharedEvent> event = [device newSharedEvent];
    MTLTextureDescriptor *textureDescriptor = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
        width:ODTriangleWidth height:ODTriangleHeight mipmapped:NO];
    textureDescriptor.storageMode = MTLStorageModePrivate;
    textureDescriptor.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
    id<MTLTexture> target = [device newTextureWithDescriptor:textureDescriptor];
    if (queue == nil || event == nil || target == nil) return ODTriangleNoMemory;

    ODTriangleSession *session = [ODTriangleSession new];
    session.device = device;
    session.queue = queue;
    session.event = event;
    session.listener = [[MTLSharedEventListener alloc] initWithDispatchQueue:dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0)];
    session.target = target;
    *outSession = (__bridge_retained od_graphics_lab_triangle_session *)session;
    return ODTriangleOK;
}

void od_graphics_lab_triangle_destroy(od_graphics_lab_triangle_session *handle) {
    if (handle != NULL) CFBridgingRelease(handle);
}

uint32_t od_graphics_lab_triangle_last_committed_fault_mask_for_test(
    od_graphics_lab_triangle_session *handle) {
    ODTriangleSession *session = ODTriangleContext(handle);
    return session == nil ? 0 : session.lastCommittedWaitFaultMaskForTest;
}

int32_t od_graphics_lab_triangle_draw(
    od_graphics_lab_triangle_session *handle,
    const uint8_t *vertexTokens, size_t vertexTokensLen,
    const uint8_t *fragmentTokens, size_t fragmentTokensLen,
    const uint8_t *vertexMslBytes, size_t vertexMslLen,
    const uint8_t *fragmentMslBytes, size_t fragmentMslLen,
    const uint8_t vertices[36], uint32_t clearRgba, uint32_t clockwiseFront,
    uint64_t vertexHint, uint64_t fragmentHint, uint64_t pipelineHint,
    uint8_t *outBgrx, size_t outLen, uint32_t timeoutMs,
    od_graphics_lab_triangle_facts *facts)
{
    dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, (int64_t)timeoutMs * NSEC_PER_MSEC);
    ODTriangleSession *session = ODTriangleContext(handle);
    if (session == nil) return ODTriangleInvalid;
    if (session.lost) return ODTriangleDeviceLost;
    if (vertices == NULL || outBgrx == NULL || outLen != ODTriangleOutputBytes ||
        clockwiseFront > 1 || timeoutMs == 0) return ODTriangleInvalid;
    NSData *vertexTokenData = ODData(vertexTokens, vertexTokensLen);
    NSData *fragmentTokenData = ODData(fragmentTokens, fragmentTokensLen);
    NSData *vertexMslData = ODData(vertexMslBytes, vertexMslLen);
    NSData *fragmentMslData = ODData(fragmentMslBytes, fragmentMslLen);
    if (vertexTokensLen > 4096 || fragmentTokensLen > 4096 || vertexTokenData == nil ||
        fragmentTokenData == nil || vertexMslData == nil || fragmentMslData == nil) return ODTriangleInvalid;

    NSError *error = nil;
    ODTriangleShaderEntry *vertex = ODCompileShader(session, vertexTokenData, vertexMslData, vertexHint, YES, &error);
    if (vertex == nil) { ODTriangleFacts(session, facts, session.event.signaledValue, NO); return ODTriangleCompile; }
    ODTriangleShaderEntry *fragment = ODCompileShader(session, fragmentTokenData, fragmentMslData, fragmentHint, NO, &error);
    if (fragment == nil) { ODTriangleFacts(session, facts, session.event.signaledValue, NO); return ODTriangleCompile; }
    id<MTLRenderPipelineState> pipeline = ODPipeline(
        session, vertex, fragment, vertexHint, fragmentHint, pipelineHint,
        clockwiseFront != 0, &error);
    if (pipeline == nil) { ODTriangleFacts(session, facts, session.event.signaledValue, NO); return ODTriangleCompile; }
    if (dispatch_time(DISPATCH_TIME_NOW, 0) > deadline) {
        ODTriangleMarkLost(session);
        ODTriangleFacts(session, facts, session.event.signaledValue, NO);
        return ODTriangleTimeout;
    }

    id<MTLBuffer> vertexBuffer = [session.device newBufferWithBytes:vertices length:36 options:MTLResourceStorageModeShared];
    size_t visibleRowBytes = (size_t)ODTriangleWidth * 4;
    size_t rowBytes = (visibleRowBytes + 255u) & ~(size_t)255u;
    size_t stagingBytes = rowBytes * ODTriangleHeight;
    id<MTLBuffer> staging = [session.device newBufferWithLength:stagingBytes options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> commandBuffer = [session.queue commandBuffer];
    if (vertexBuffer == nil || staging == nil || commandBuffer == nil) {
        ODTriangleFacts(session, facts, session.event.signaledValue, NO);
        return ODTriangleNoMemory;
    }

    MTLRenderPassDescriptor *clearPass = [MTLRenderPassDescriptor renderPassDescriptor];
    clearPass.colorAttachments[0].texture = session.target;
    clearPass.colorAttachments[0].loadAction = MTLLoadActionClear;
    clearPass.colorAttachments[0].storeAction = MTLStoreActionStore;
    clearPass.colorAttachments[0].clearColor = MTLClearColorMake((double)(clearRgba & 0xffu) / 255.0,
        (double)((clearRgba >> 8) & 0xffu) / 255.0, (double)((clearRgba >> 16) & 0xffu) / 255.0,
        (double)((clearRgba >> 24) & 0xffu) / 255.0);
    id<MTLRenderCommandEncoder> clearEncoder = [commandBuffer renderCommandEncoderWithDescriptor:clearPass];
    if (clearEncoder == nil) {
        ODTriangleMarkLost(session);
        ODTriangleFacts(session, facts, session.event.signaledValue, NO);
        return ODTriangleDeviceLost;
    }
    [clearEncoder endEncoding];

    MTLRenderPassDescriptor *drawPass = [MTLRenderPassDescriptor renderPassDescriptor];
    drawPass.colorAttachments[0].texture = session.target;
    drawPass.colorAttachments[0].loadAction = MTLLoadActionLoad;
    drawPass.colorAttachments[0].storeAction = MTLStoreActionStore;
    id<MTLRenderCommandEncoder> drawEncoder = [commandBuffer renderCommandEncoderWithDescriptor:drawPass];
    if (drawEncoder == nil) {
        ODTriangleMarkLost(session);
        ODTriangleFacts(session, facts, session.event.signaledValue, NO);
        return ODTriangleDeviceLost;
    }
    [drawEncoder setRenderPipelineState:pipeline];
    [drawEncoder setVertexBuffer:vertexBuffer offset:0 atIndex:0];
    [drawEncoder setFrontFacingWinding:clockwiseFront ? MTLWindingClockwise : MTLWindingCounterClockwise];
    [drawEncoder setCullMode:MTLCullModeBack];
    [drawEncoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [drawEncoder endEncoding];

    id<MTLBlitCommandEncoder> blit = [commandBuffer blitCommandEncoder];
    if (blit == nil) {
        ODTriangleMarkLost(session);
        ODTriangleFacts(session, facts, session.event.signaledValue, NO);
        return ODTriangleDeviceLost;
    }
    [blit copyFromTexture:session.target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0)
               sourceSize:MTLSizeMake(ODTriangleWidth, ODTriangleHeight, 1) toBuffer:staging destinationOffset:0
    destinationBytesPerRow:rowBytes destinationBytesPerImage:stagingBytes];
    [blit endEncoding];
    uint64_t fence = session.event.signaledValue + 1;
    [commandBuffer encodeSignalEvent:session.event value:fence];
    int32_t status = ODWait(session, commandBuffer, fence, deadline);
    if (status != ODTriangleOK) {
        ODTriangleMarkLost(session);
        ODTriangleFacts(session, facts, session.event.signaledValue, NO);
        return status;
    }
    const uint8_t *source = staging.contents;
    for (uint32_t y = 0; y < ODTriangleHeight; ++y) {
        const uint8_t *sourceRow = source + (size_t)y * rowBytes;
        uint8_t *destinationRow = outBgrx + (size_t)y * visibleRowBytes;
        for (uint32_t x = 0; x < ODTriangleWidth; ++x) {
            destinationRow[(size_t)x * 4] = sourceRow[(size_t)x * 4 + 2];
            destinationRow[(size_t)x * 4 + 1] = sourceRow[(size_t)x * 4 + 1];
            destinationRow[(size_t)x * 4 + 2] = sourceRow[(size_t)x * 4];
            destinationRow[(size_t)x * 4 + 3] = 0;
        }
    }
    ODTriangleFacts(session, facts, session.event.signaledValue, YES);
    return ODTriangleOK;
}

// Per-session fault injection is reachable only from the cfg(test) Rust module.
void od_graphics_lab_triangle_fail_next_wait_for_test(od_graphics_lab_triangle_session *handle, uint32_t mask) {
    ODTriangleSession *session = ODTriangleContext(handle);
    if (session != nil) session.nextWaitFaultMaskForTest = mask & 3u;
}
