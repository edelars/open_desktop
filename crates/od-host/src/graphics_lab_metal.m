#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <dispatch/dispatch.h>
#include <limits.h>
#include <stdatomic.h>
#include "graphics_lab_metal.h"
#include "graphics_lab_metal_internal.h"

@interface ODGraphicsLabMetalProbe : NSObject
@property(nonatomic, strong) NSLock *lock;
@property(nonatomic, strong) NSPointerArray *textures;
@property(nonatomic, strong) NSPointerArray *vertexBuffers;
@property(nonatomic, strong) NSPointerArray *stagingBuffers;
@property(nonatomic, strong) NSPointerArray *commandBuffers;
- (void)recordCreated:(uint32_t)kind;
- (void)recordDeallocated:(uint32_t)kind;
- (void)recordSDKObject:(id)object bit:(uint32_t)bit;
- (void)recordCommit;
- (void)recordRetired;
- (uint32_t)readField:(uint32_t)field;
@end

@implementation ODGraphicsLabMetalProbe {
    uint32_t _counts[5];
    uint32_t _deallocations[5];
    uint32_t _seenSDKMask;
    uint32_t _registrations[4];
    uint32_t _committed;
    uint32_t _retiredCallbacks;
}
- (instancetype)init {
    self = [super init];
    if (self != nil) {
        self.lock = [NSLock new];
        if (self.lock == nil) return nil;
        self.textures = [NSPointerArray weakObjectsPointerArray];
        self.vertexBuffers = [NSPointerArray weakObjectsPointerArray];
        self.stagingBuffers = [NSPointerArray weakObjectsPointerArray];
        self.commandBuffers = [NSPointerArray weakObjectsPointerArray];
        if (self.textures == nil || self.vertexBuffers == nil ||
            self.stagingBuffers == nil || self.commandBuffers == nil) return nil;
    }
    return self;
}
- (void)recordCreated:(uint32_t)kind {
    if (kind >= 5) return;
    [self.lock lock];
    _counts[kind] += 1;
    [self.lock unlock];
}
- (void)recordDeallocated:(uint32_t)kind {
    if (kind >= 5) return;
    [self.lock lock];
    _deallocations[kind] += 1;
    [self.lock unlock];
}
- (void)recordSDKObject:(id)object bit:(uint32_t)bit {
    if (object == nil) return;
    NSPointerArray *objects = nil;
    uint32_t index = 0;
    switch (bit) {
        case 1u: objects = self.textures; index = 0; break;
        case 2u: objects = self.vertexBuffers; index = 1; break;
        case 4u: objects = self.stagingBuffers; index = 2; break;
        case 8u: objects = self.commandBuffers; index = 3; break;
        default: break;
    }
    if (objects == nil) return;
    [objects addPointer:(__bridge void *)object];
    [self.lock lock];
    _seenSDKMask |= bit;
    _registrations[index] += 1;
    [self.lock unlock];
}
- (void)recordCommit {
    [self.lock lock];
    _committed += 1;
    [self.lock unlock];
}
- (void)recordRetired {
    [self.lock lock];
    _retiredCallbacks += 1;
    [self.lock unlock];
}
- (uint32_t)readField:(uint32_t)field {
    if (field > 17) return 0;
    if (field == 11) {
        @autoreleasepool {
            uint32_t value = 0;
            if (self.textures.allObjects.count != 0) value |= 1u;
            if (self.vertexBuffers.allObjects.count != 0) value |= 2u;
            if (self.stagingBuffers.allObjects.count != 0) value |= 4u;
            if (self.commandBuffers.allObjects.count != 0) value |= 8u;
            return value;
        }
    }
    [self.lock lock];
    uint32_t value = 0;
    if (field < 5) value = _counts[field];
    else if (field < 10) value = _deallocations[field - 5];
    else if (field == 10) value = _seenSDKMask;
    else if (field == 12) value = _committed;
    else if (field == 13) value = _retiredCallbacks;
    else value = _registrations[field - 14];
    [self.lock unlock];
    return value;
}
@end

@interface ODGraphicsLabMetalContext : NSObject
@property(nonatomic, strong) ODGraphicsLabMetalProbe *probe;
@property(nonatomic, strong) NSData *deviceNameBytes;
@property(nonatomic, strong) id<MTLDevice> device;
@property(nonatomic, strong) id<MTLCommandQueue> queue;
@property(nonatomic, strong) id<MTLSharedEvent> event;
@property(nonatomic, strong) MTLSharedEventListener *listener;
@property(nonatomic, strong) id<MTLTexture> texture;
@property(nonatomic, strong) id<MTLBuffer> vertices;
@property(nonatomic) uint32_t verticesId;
@property(nonatomic, strong) ODGraphicsLabMetalShaderEntry *vertexShader;
@property(nonatomic, strong) ODGraphicsLabMetalShaderEntry *vertexCache;
@property(nonatomic) uint32_t vertexShaderId;
@property(nonatomic, strong) ODGraphicsLabMetalShaderEntry *pixelShader;
@property(nonatomic, strong) ODGraphicsLabMetalShaderEntry *pixelCache;
@property(nonatomic) uint32_t pixelShaderId;
@property(nonatomic, strong) ODGraphicsLabMetalPipelineEntry *pipeline;
@property(nonatomic) BOOL lost;
@property(nonatomic) uint32_t width;
@property(nonatomic) uint32_t height;
@property(nonatomic) BOOL failNextTargetAllocationForTest;
@property(nonatomic) BOOL failNextPresentStagingAllocationForTest;
@property(nonatomic) BOOL failNextVerticesAllocationForTest;
@property(nonatomic) BOOL failNextCommandBufferForTest;
@property(nonatomic, strong) NSLock *lifecycleLock;
@property(nonatomic, strong) id latestCommitRetirement;
// Test-only: mask retirement visibility without affecting the command buffer,
// completion callback, event signal, or GPU work itself.
@property(nonatomic) BOOL holdRetirementVisibilityForTest;
@property(nonatomic) BOOL suppressNextCompletionNotificationForTest;
@property(nonatomic) BOOL suppressNextEventNotificationForTest;
@property(nonatomic) BOOL failNextCommandForTest;
@property(nonatomic) uint32_t failNextPreparationSiteForTest;
@property(nonatomic) uint32_t completionNotificationTimeoutMsForTest;
@property(nonatomic) uint32_t eventNotificationTimeoutMsForTest;
@end
@implementation ODGraphicsLabMetalContext
- (void)dealloc {
    [self.probe recordDeallocated:0];
}
@end

@interface ODGraphicsLabMetalCommitRetirement : NSObject
{
    atomic_bool _retired;
}
@property(nonatomic, strong) ODGraphicsLabMetalProbe *probe;
- (void)markRetired;
- (BOOL)isRetired;
@end
@implementation ODGraphicsLabMetalCommitRetirement
- (instancetype)init {
    self = [super init];
    if (self != nil) atomic_init(&_retired, false);
    return self;
}
- (void)markRetired {
    atomic_store_explicit(&_retired, true, memory_order_release);
    [self.probe recordRetired];
}
- (BOOL)isRetired {
    return atomic_load_explicit(&_retired, memory_order_acquire);
}
- (void)dealloc {
    [self.probe recordDeallocated:4];
}
@end

@implementation ODGraphicsLabMetalShaderEntry
- (void)dealloc {
    [self.probe recordDeallocated:self.stage == 3 ? 1 : 2];
}
@end

@implementation ODGraphicsLabMetalPipelineEntry
- (void)dealloc {
    [self.probe recordDeallocated:3];
}
@end

enum {
    ODMetalOK = 0,
    ODMetalInvalidArgument = 1,
    ODMetalUnavailable = 2,
    ODMetalAllocation = 3,
    ODMetalEncoding = 4,
    ODMetalTimeout = 5,
    ODMetalCommandFailed = 6,
    ODMetalBufferTooSmall = 7,
    ODMetalCompile = 8,
};

static ODGraphicsLabMetalContext *ODContext(od_graphics_lab_metal *handle) {
    return handle == NULL ? nil : (__bridge ODGraphicsLabMetalContext *)handle;
}

static void ODSetFacts(od_graphics_lab_metal_facts *facts, uint64_t eventValue, int32_t status) {
    if (facts == NULL) return;
    facts->event_value = eventValue;
    facts->completion_status = status == ODMetalOK ? 0 : -1;
    facts->operation_status = status;
}

static dispatch_time_t ODDeadline(uint32_t timeoutMs) {
    uint64_t timeoutNs = (uint64_t)timeoutMs * NSEC_PER_MSEC;
    return dispatch_time(DISPATCH_TIME_NOW, (int64_t)timeoutNs);
}

static uint32_t ODTakePreparationFailure(ODGraphicsLabMetalContext *context,
                                         uint32_t firstSite, uint32_t lastSite) {
    if (context == nil || context.lifecycleLock == nil) return 0;
    [context.lifecycleLock lock];
    uint32_t site = context.failNextPreparationSiteForTest;
    if (site >= firstSite && site <= lastSite) context.failNextPreparationSiteForTest = 0;
    else site = 0;
    [context.lifecycleLock unlock];
    return site;
}

static BOOL ODRetirementIsComplete(ODGraphicsLabMetalCommitRetirement *retirement) {
    return retirement == nil || retirement.isRetired;
}

static int32_t ODSubmitAndWait(
    ODGraphicsLabMetalContext *context,
    id<MTLCommandBuffer> commandBuffer,
    uint64_t eventValue,
    dispatch_time_t deadline,
    od_graphics_lab_metal_facts *facts)
{
    if (context == nil || commandBuffer == nil || context.event == nil || eventValue == 0) {
        ODSetFacts(facts, context == nil || context.event == nil ? 0 : context.event.signaledValue,
                   ODMetalInvalidArgument);
        return ODMetalInvalidArgument;
    }

    uint32_t failSite = ODTakePreparationFailure(context, 13, 15);
    dispatch_semaphore_t completionSignal = failSite == 13 ? nil : dispatch_semaphore_create(0);
    dispatch_semaphore_t eventSignal = failSite == 14 ? nil : dispatch_semaphore_create(0);
    ODGraphicsLabMetalCommitRetirement *retirement = failSite == 15 ? nil :
        [ODGraphicsLabMetalCommitRetirement new];
    if (completionSignal == nil || eventSignal == nil || retirement == nil) {
        ODSetFacts(facts, context.event.signaledValue, ODMetalAllocation);
        return ODMetalAllocation;
    }
    [context.lifecycleLock lock];
    retirement.probe = context.probe;
    if (context.probe != nil) [context.probe recordCreated:4];
    context.latestCommitRetirement = retirement;
    BOOL suppressCompletion = context.suppressNextCompletionNotificationForTest;
    BOOL suppressEvent = context.suppressNextEventNotificationForTest;
    BOOL failCommand = context.failNextCommandForTest;
    context.failNextCommandForTest = NO;
    uint32_t injectedTimeoutMs = UINT32_MAX;
    if (suppressCompletion) {
        injectedTimeoutMs = context.completionNotificationTimeoutMsForTest;
        context.suppressNextCompletionNotificationForTest = NO;
    }
    if (suppressEvent) {
        uint32_t eventTimeout = context.eventNotificationTimeoutMsForTest;
        if (eventTimeout < injectedTimeoutMs) injectedTimeoutMs = eventTimeout;
        context.suppressNextEventNotificationForTest = NO;
    }
    [context.lifecycleLock unlock];
    if (injectedTimeoutMs != UINT32_MAX) {
        dispatch_time_t injectedDeadline = ODDeadline(injectedTimeoutMs);
        if (injectedDeadline < deadline) deadline = injectedDeadline;
    }
    __strong ODGraphicsLabMetalContext *retainedContext = context;
    __block BOOL commandSucceeded = NO;
    [commandBuffer addCompletedHandler:^(id<MTLCommandBuffer> finished) {
        @autoreleasepool {
            commandSucceeded = !failCommand && finished.status == MTLCommandBufferStatusCompleted;
            [retirement markRetired];
            if (!suppressCompletion) dispatch_semaphore_signal(completionSignal);
            (void)retainedContext;
        }
    }];
    [context.event notifyListener:context.listener atValue:eventValue block:^(id<MTLSharedEvent> event, uint64_t value) {
        @autoreleasepool {
            (void)event;
            (void)value;
            if (!suppressEvent) dispatch_semaphore_signal(eventSignal);
        }
    }];
    [commandBuffer commit];
    [context.probe recordCommit];

    if (dispatch_semaphore_wait(completionSignal, deadline) != 0) {
        context.lost = YES;
        ODSetFacts(facts, context.event.signaledValue, ODMetalTimeout);
        return ODMetalTimeout;
    }
    if (!commandSucceeded) {
        context.lost = YES;
        ODSetFacts(facts, context.event.signaledValue, ODMetalCommandFailed);
        return ODMetalCommandFailed;
    }
    if (dispatch_semaphore_wait(eventSignal, deadline) != 0 || context.event.signaledValue < eventValue) {
        context.lost = YES;
        ODSetFacts(facts, context.event.signaledValue, ODMetalTimeout);
        return ODMetalTimeout;
    }
    ODSetFacts(facts, context.event.signaledValue, ODMetalOK);
    return ODMetalOK;
}

static id<MTLCommandBuffer> ODCommandBuffer(ODGraphicsLabMetalContext *context) {
    if (context == nil || context.queue == nil) return nil;
    if (context.lifecycleLock != nil) [context.lifecycleLock lock];
    BOOL fail = context.failNextCommandBufferForTest;
    context.failNextCommandBufferForTest = NO;
    if (context.lifecycleLock != nil) [context.lifecycleLock unlock];
    id<MTLCommandBuffer> commandBuffer = fail ? nil : [context.queue commandBuffer];
    [context.probe recordSDKObject:commandBuffer bit:8u];
    return commandBuffer;
}

static int32_t ODEncodeClear(ODGraphicsLabMetalContext *context,
    id<MTLCommandBuffer> commandBuffer, uint32_t rgba) {
    if (context == nil || context.texture == nil || commandBuffer == nil) return ODMetalInvalidArgument;
    uint32_t failSite = ODTakePreparationFailure(context, 12, 12);
    MTLRenderPassDescriptor *pass = failSite == 12 ? nil : [MTLRenderPassDescriptor renderPassDescriptor];
    if (pass == nil) return ODMetalAllocation;
    pass.colorAttachments[0].texture = context.texture;
    pass.colorAttachments[0].loadAction = MTLLoadActionClear;
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    pass.colorAttachments[0].clearColor = MTLClearColorMake(
        (double)(rgba & 0xffu) / 255.0,
        (double)((rgba >> 8) & 0xffu) / 255.0,
        (double)((rgba >> 16) & 0xffu) / 255.0,
        (double)((rgba >> 24) & 0xffu) / 255.0);
    id<MTLRenderCommandEncoder> encoder = [commandBuffer renderCommandEncoderWithDescriptor:pass];
    if (encoder == nil) return ODMetalEncoding;
    [encoder endEncoding];
    return ODMetalOK;
}

static BOOL ODShaderMatchesBytes(ODGraphicsLabMetalShaderEntry *entry,
    const uint8_t *tokens, size_t tokenLength, const uint8_t *msl, size_t mslLength,
    uint64_t hint, uint32_t stage);

static BOOL ODShaderMatches(ODGraphicsLabMetalShaderEntry *entry, NSData *tokens, NSData *msl,
                            uint64_t hint, uint32_t stage) {
    return ODShaderMatchesBytes(entry, tokens.bytes, tokens.length, msl.bytes, msl.length, hint, stage);
}

static BOOL ODShaderMatchesBytes(ODGraphicsLabMetalShaderEntry *entry,
    const uint8_t *tokens, size_t tokenLength, const uint8_t *msl, size_t mslLength,
    uint64_t hint, uint32_t stage) {
    return entry != nil && entry.keyHint == hint && entry.stage == stage &&
        entry.tokenBytes.length == tokenLength && entry.mslBytes.length == mslLength &&
        memcmp(entry.tokenBytes.bytes, tokens, tokenLength) == 0 &&
        memcmp(entry.mslBytes.bytes, msl, mslLength) == 0;
}

ODGraphicsLabMetalShaderEntry *ODGraphicsLabMetalCompileShader(
    id<MTLDevice> device, NSData *tokens, NSData *msl, uint64_t hint, uint32_t stage,
    ODGraphicsLabMetalShaderEntry *cached, ODGraphicsLabMetalContext *context, BOOL *compiled,
    ODGraphicsLabMetalPreparationStatus *status, NSError **outError) {
    if (status != NULL) *status = ODGraphicsLabMetalPreparationOK;
    if (compiled != NULL) *compiled = NO;
    if (ODShaderMatches(cached, tokens, msl, hint, stage)) return cached;
    if (device == nil || (stage != 3 && stage != 4)) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationCompile;
        return nil;
    }
    NSString *source = ODTakePreparationFailure(context, 3, 3) == 3 ? nil : [NSString alloc];
    if (source == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationAllocation;
        return nil;
    }
    source = [source initWithData:msl encoding:NSUTF8StringEncoding];
    if (source == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationCompile;
        return nil;
    }
    MTLCompileOptions *options = ODTakePreparationFailure(context, 4, 4) == 4 ? nil : [MTLCompileOptions new];
    if (options == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationAllocation;
        return nil;
    }
    options.languageVersion = MTLLanguageVersion3_1;
    #pragma clang diagnostic push
    #pragma clang diagnostic ignored "-Wdeprecated-declarations"
    options.fastMathEnabled = NO;
    #pragma clang diagnostic pop
    id<MTLLibrary> library = ODTakePreparationFailure(context, 9, 9) == 9 ? nil :
        [device newLibraryWithSource:source options:options error:outError];
    if (library == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationCompile;
        return nil;
    }
    NSString *name = stage == 3 ? @"od_vertex" : @"od_fragment";
    id<MTLFunction> function = [library newFunctionWithName:name];
    MTLFunctionType expectedType = stage == 3 ? MTLFunctionTypeVertex : MTLFunctionTypeFragment;
    if (function == nil || function.functionType != expectedType) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationCompile;
        return nil;
    }
    ODGraphicsLabMetalShaderEntry *entry = ODTakePreparationFailure(context, 5, 5) == 5 ? nil :
        [ODGraphicsLabMetalShaderEntry new];
    if (entry == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationAllocation;
        return nil;
    }
    entry.tokenBytes = tokens;
    entry.mslBytes = msl;
    entry.keyHint = hint;
    entry.stage = stage;
    entry.library = library;
    entry.function = function;
    if (compiled != NULL) *compiled = YES;
    return entry;
}

static BOOL ODPipelineMatches(ODGraphicsLabMetalPipelineEntry *entry,
    ODGraphicsLabMetalShaderEntry *vertex, ODGraphicsLabMetalShaderEntry *fragment,
    uint64_t vertexHint, uint64_t fragmentHint, uint64_t pipelineHint, BOOL clockwiseFront) {
    return entry != nil && entry.vertexKeyHint == vertexHint &&
           entry.fragmentKeyHint == fragmentHint && entry.pipelineKeyHint == pipelineHint &&
           entry.clockwiseFront == clockwiseFront &&
           [entry.vertexTokenBytes isEqualToData:vertex.tokenBytes] &&
           [entry.fragmentTokenBytes isEqualToData:fragment.tokenBytes] &&
           [entry.vertexMslBytes isEqualToData:vertex.mslBytes] &&
           [entry.fragmentMslBytes isEqualToData:fragment.mslBytes];
}

ODGraphicsLabMetalPipelineEntry *ODGraphicsLabMetalCreatePipeline(
    id<MTLDevice> device, ODGraphicsLabMetalShaderEntry *vertex,
    ODGraphicsLabMetalShaderEntry *fragment, uint64_t vertexHint, uint64_t fragmentHint,
    uint64_t pipelineHint, BOOL clockwiseFront, ODGraphicsLabMetalPipelineEntry *cached,
    ODGraphicsLabMetalContext *context, BOOL *created,
    ODGraphicsLabMetalPreparationStatus *status, NSError **outError) {
    if (status != NULL) *status = ODGraphicsLabMetalPreparationOK;
    if (created != NULL) *created = NO;
    if (ODPipelineMatches(cached, vertex, fragment, vertexHint, fragmentHint, pipelineHint,
                          clockwiseFront)) return cached;
    if (device == nil || vertex == nil || fragment == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationCompile;
        return nil;
    }
    MTLVertexDescriptor *vertexDescriptor = ODTakePreparationFailure(context, 6, 6) == 6 ? nil :
        [MTLVertexDescriptor vertexDescriptor];
    if (vertexDescriptor == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationAllocation;
        return nil;
    }
    vertexDescriptor.attributes[0].format = MTLVertexFormatFloat3;
    vertexDescriptor.attributes[0].offset = 0;
    vertexDescriptor.attributes[0].bufferIndex = 0;
    vertexDescriptor.layouts[0].stride = 12;
    vertexDescriptor.layouts[0].stepFunction = MTLVertexStepFunctionPerVertex;
    vertexDescriptor.layouts[0].stepRate = 1;
    MTLRenderPipelineDescriptor *descriptor = ODTakePreparationFailure(context, 7, 7) == 7 ? nil :
        [MTLRenderPipelineDescriptor new];
    if (descriptor == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationAllocation;
        return nil;
    }
    descriptor.vertexFunction = vertex.function;
    descriptor.fragmentFunction = fragment.function;
    descriptor.vertexDescriptor = vertexDescriptor;
    descriptor.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
    descriptor.rasterSampleCount = 1;
    id<MTLRenderPipelineState> state = ODTakePreparationFailure(context, 10, 10) == 10 ? nil :
        [device newRenderPipelineStateWithDescriptor:descriptor error:outError];
    if (state == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationCompile;
        return nil;
    }
    ODGraphicsLabMetalPipelineEntry *entry = ODTakePreparationFailure(context, 8, 8) == 8 ? nil :
        [ODGraphicsLabMetalPipelineEntry new];
    if (entry == nil) {
        if (status != NULL) *status = ODGraphicsLabMetalPreparationAllocation;
        return nil;
    }
    entry.vertexTokenBytes = vertex.tokenBytes;
    entry.fragmentTokenBytes = fragment.tokenBytes;
    entry.vertexMslBytes = vertex.mslBytes;
    entry.fragmentMslBytes = fragment.mslBytes;
    entry.vertexKeyHint = vertexHint;
    entry.fragmentKeyHint = fragmentHint;
    entry.pipelineKeyHint = pipelineHint;
    entry.clockwiseFront = clockwiseFront;
    entry.state = state;
    if (created != NULL) *created = YES;
    return entry;
}

static int32_t ODCreateContext(od_graphics_lab_metal **outContext, uint32_t failureSite,
                               ODGraphicsLabMetalProbe *probe) {
    if (outContext == NULL) return ODMetalInvalidArgument;
    *outContext = NULL;
    if (failureSite > 5) return ODMetalInvalidArgument;
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    if (device == nil) return ODMetalUnavailable;
    ODGraphicsLabMetalContext *context = failureSite == 1 ? nil :
        [ODGraphicsLabMetalContext new];
    if (context == nil) return ODMetalAllocation;
    context.probe = probe;
    if (probe != nil) [probe recordCreated:0];
    MTLSharedEventListener *listener = failureSite == 2 ? nil :
        [[MTLSharedEventListener alloc] initWithDispatchQueue:
            dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0)];
    if (listener == nil) return ODMetalAllocation;
    NSLock *lifecycleLock = failureSite == 3 ? nil : [NSLock new];
    if (lifecycleLock == nil) return ODMetalAllocation;
    id<MTLCommandQueue> queue = failureSite == 4 ? nil : [device newCommandQueue];
    if (queue == nil) return ODMetalAllocation;
    id<MTLSharedEvent> event = failureSite == 5 ? nil : [device newSharedEvent];
    if (event == nil) return ODMetalAllocation;
    event.signaledValue = 0;

    context.device = device;
    NSString *name = [device.name copy] ?: @"";
    const char *deviceName = name.UTF8String ?: "";
    context.deviceNameBytes = [NSData dataWithBytes:deviceName length:strlen(deviceName) + 1];
    context.queue = queue;
    context.event = event;
    context.listener = listener;
    context.lifecycleLock = lifecycleLock;
    context.holdRetirementVisibilityForTest = NO;
    *outContext = (__bridge_retained od_graphics_lab_metal *)context;
    return ODMetalOK;
}

int32_t od_graphics_lab_metal_create(od_graphics_lab_metal **outContext) {
    @autoreleasepool {
        return ODCreateContext(outContext, 0, nil);
    }
}

int32_t od_graphics_lab_metal_create_failing_for_test(
    od_graphics_lab_metal **outContext, uint32_t failureSite) {
    @autoreleasepool {
        return ODCreateContext(outContext, failureSite, nil);
    }
}

void od_graphics_lab_metal_destroy(od_graphics_lab_metal *handle) {
    @autoreleasepool {
        if (handle != NULL) CFBridgingRelease(handle);
    }
}

const char *od_graphics_lab_metal_device_name(const od_graphics_lab_metal *handle) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext((od_graphics_lab_metal *)handle);
        return context == nil || context.deviceNameBytes == nil ? "" : context.deviceNameBytes.bytes;
    }
}

int32_t od_graphics_lab_metal_retired(const od_graphics_lab_metal *handle) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext((od_graphics_lab_metal *)handle);
        if (context == nil) return 0;
        [context.lifecycleLock lock];
        ODGraphicsLabMetalCommitRetirement *retirement = context.latestCommitRetirement;
        BOOL held = context.holdRetirementVisibilityForTest;
        [context.lifecycleLock unlock];
        return !held && ODRetirementIsComplete(retirement) ? 1 : 0;
    }
}

void od_graphics_lab_metal_hold_retirement_for_test(
    od_graphics_lab_metal *handle, uint32_t hold) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context == nil) return;
        [context.lifecycleLock lock];
        context.holdRetirementVisibilityForTest = hold != 0;
        [context.lifecycleLock unlock];
    }
}

uint64_t od_graphics_lab_metal_event_value_for_test(const od_graphics_lab_metal *handle) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext((od_graphics_lab_metal *)handle);
        return context == nil || context.event == nil ? 0 : context.event.signaledValue;
    }
}

void od_graphics_lab_metal_suppress_next_completion_notification_for_test(
    od_graphics_lab_metal *handle, uint32_t timeoutMs) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context == nil) return;
        [context.lifecycleLock lock];
        context.suppressNextCompletionNotificationForTest = YES;
        context.completionNotificationTimeoutMsForTest = timeoutMs == 0 ? 1 : timeoutMs;
        [context.lifecycleLock unlock];
    }
}

void od_graphics_lab_metal_suppress_next_event_notification_for_test(
    od_graphics_lab_metal *handle, uint32_t timeoutMs) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context == nil) return;
        [context.lifecycleLock lock];
        context.suppressNextEventNotificationForTest = YES;
        context.eventNotificationTimeoutMsForTest = timeoutMs == 0 ? 1 : timeoutMs;
        [context.lifecycleLock unlock];
    }
}

void od_graphics_lab_metal_fail_next_command_for_test(od_graphics_lab_metal *handle) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context == nil) return;
        [context.lifecycleLock lock];
        context.failNextCommandForTest = YES;
        [context.lifecycleLock unlock];
    }
}

int32_t od_graphics_lab_metal_target(
    od_graphics_lab_metal *handle, uint32_t width, uint32_t height, uint64_t eventValue,
    uint32_t timeoutMs, od_graphics_lab_metal_facts *facts)
{
    @autoreleasepool {
        dispatch_time_t deadline = ODDeadline(timeoutMs);
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context != nil && context.lost) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalCommandFailed);
            return ODMetalCommandFailed;
        }
        if (context == nil || width == 0 || height == 0 || width > 800 || height > 600 || context.texture != nil ||
            eventValue <= context.event.signaledValue) {
            ODSetFacts(facts, context == nil || context.event == nil ? 0 : context.event.signaledValue,
                       ODMetalInvalidArgument);
            return ODMetalInvalidArgument;
        }

        if (context.failNextTargetAllocationForTest) {
            context.failNextTargetAllocationForTest = NO;
            ODSetFacts(facts, context.event.signaledValue, ODMetalAllocation);
            return ODMetalAllocation;
        }

        uint32_t failSite = ODTakePreparationFailure(context, 11, 11);
        MTLTextureDescriptor *descriptor = failSite == 11 ? nil :
            [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                                                                               width:width
                                                                                              height:height
                                                                                           mipmapped:NO];
        if (descriptor == nil) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalAllocation);
            return ODMetalAllocation;
        }
        descriptor.storageMode = MTLStorageModePrivate;
        descriptor.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        context.texture = [context.device newTextureWithDescriptor:descriptor];
        if (context.texture == nil) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalAllocation);
            return ODMetalAllocation;
        }
        [context.probe recordSDKObject:context.texture bit:1u];
        context.width = width;
        context.height = height;
        id<MTLCommandBuffer> commandBuffer = ODCommandBuffer(context);
        if (commandBuffer == nil) {
            context.texture = nil;
            context.width = 0;
            context.height = 0;
            ODSetFacts(facts, context.event.signaledValue, ODMetalAllocation);
            return ODMetalAllocation;
        }
        int32_t encodeStatus = ODEncodeClear(context, commandBuffer, 0);
        if (encodeStatus != ODMetalOK) {
            context.texture = nil;
            context.width = 0;
            context.height = 0;
            ODSetFacts(facts, context.event.signaledValue, encodeStatus);
            return encodeStatus;
        }
        [commandBuffer encodeSignalEvent:context.event value:eventValue];
        int32_t status = ODSubmitAndWait(context, commandBuffer, eventValue, deadline, facts);
        if (status != ODMetalOK) {
            context.texture = nil;
            context.width = 0;
            context.height = 0;
        }
        return status;
    }
}

int32_t od_graphics_lab_metal_clear(
    od_graphics_lab_metal *handle, uint32_t rgba, uint64_t eventValue, uint32_t timeoutMs,
    od_graphics_lab_metal_facts *facts)
{
    @autoreleasepool {
        dispatch_time_t deadline = ODDeadline(timeoutMs);
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context != nil && context.lost) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalCommandFailed);
            return ODMetalCommandFailed;
        }
        if (context == nil || context.texture == nil || eventValue <= context.event.signaledValue) {
            ODSetFacts(facts, context == nil || context.event == nil ? 0 : context.event.signaledValue,
                       ODMetalInvalidArgument);
            return ODMetalInvalidArgument;
        }
        id<MTLCommandBuffer> commandBuffer = ODCommandBuffer(context);
        if (commandBuffer == nil) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalAllocation);
            return ODMetalAllocation;
        }
        int32_t encodeStatus = ODEncodeClear(context, commandBuffer, rgba);
        if (encodeStatus != ODMetalOK) {
            ODSetFacts(facts, context.event.signaledValue, encodeStatus);
            return encodeStatus;
        }
        [commandBuffer encodeSignalEvent:context.event value:eventValue];
        return ODSubmitAndWait(context, commandBuffer, eventValue, deadline, facts);
    }
}

int32_t od_graphics_lab_metal_present(
    od_graphics_lab_metal *handle, uint32_t width, uint32_t height, uint8_t *outBgrx, size_t outLen,
    uint64_t eventValue, uint32_t timeoutMs, od_graphics_lab_metal_facts *facts)
{
    @autoreleasepool {
        dispatch_time_t deadline = ODDeadline(timeoutMs);
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context != nil && context.lost) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalCommandFailed);
            return ODMetalCommandFailed;
        }
        if (context == nil || context.texture == nil || width != context.width || height != context.height ||
            outBgrx == NULL || width == 0 || height == 0 || eventValue <= context.event.signaledValue ||
            (size_t)width > SIZE_MAX / 4 || (size_t)width * 4 > SIZE_MAX - 255) {
            ODSetFacts(facts, context == nil || context.event == nil ? 0 : context.event.signaledValue,
                       ODMetalInvalidArgument);
            return ODMetalInvalidArgument;
        }
        size_t visibleRowBytes = (size_t)width * 4;
        size_t rowBytes = (visibleRowBytes + 255u) & ~(size_t)255u;
        if ((size_t)height > SIZE_MAX / rowBytes) return ODMetalBufferTooSmall;
        size_t stagingLen = rowBytes * (size_t)height;
        size_t expectedLen = visibleRowBytes * (size_t)height;
        if (outLen != expectedLen) return ODMetalBufferTooSmall;

        BOOL failStagingAllocation = context.failNextPresentStagingAllocationForTest;
        if (failStagingAllocation) {
            context.failNextPresentStagingAllocationForTest = NO;
        }
        id<MTLBuffer> staging = failStagingAllocation ? nil :
            [context.device newBufferWithLength:stagingLen options:MTLResourceStorageModeShared];
        [context.probe recordSDKObject:staging bit:4u];
        id<MTLCommandBuffer> commandBuffer = ODCommandBuffer(context);
        if (staging == nil || commandBuffer == nil) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalAllocation);
            return ODMetalAllocation;
        }
        id<MTLBlitCommandEncoder> blit = [commandBuffer blitCommandEncoder];
        if (blit == nil) return ODMetalEncoding;
        [blit copyFromTexture:context.texture sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0)
                   sourceSize:MTLSizeMake(width, height, 1) toBuffer:staging destinationOffset:0
        destinationBytesPerRow:rowBytes destinationBytesPerImage:stagingLen];
        [blit endEncoding];
        [commandBuffer encodeSignalEvent:context.event value:eventValue];
        int32_t status = ODSubmitAndWait(context, commandBuffer, eventValue, deadline, facts);
        if (status != ODMetalOK) return status;

        const uint8_t *source = staging.contents;
        for (uint32_t y = 0; y < height; ++y) {
            const uint8_t *sourceRow = source + (size_t)y * rowBytes;
            uint8_t *destinationRow = outBgrx + (size_t)y * visibleRowBytes;
            for (uint32_t x = 0; x < width; ++x) {
                destinationRow[(size_t)x * 4] = sourceRow[(size_t)x * 4 + 2];
                destinationRow[(size_t)x * 4 + 1] = sourceRow[(size_t)x * 4 + 1];
                destinationRow[(size_t)x * 4 + 2] = sourceRow[(size_t)x * 4];
                destinationRow[(size_t)x * 4 + 3] = 0;
            }
        }
        return ODMetalOK;
    }
}

int32_t od_graphics_lab_metal_destroy_target(
    od_graphics_lab_metal *handle, od_graphics_lab_metal_facts *facts)
{
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context == nil || context.texture == nil) {
            ODSetFacts(facts, context == nil || context.event == nil ? 0 : context.event.signaledValue,
                       ODMetalInvalidArgument);
            return ODMetalInvalidArgument;
        }
        // DESTROY is CPU cleanup. It does not manufacture a Metal event or command buffer.
        context.texture = nil;
        context.width = 0;
        context.height = 0;
        ODSetFacts(facts, context.event.signaledValue, ODMetalOK);
        return ODMetalOK;
    }
}

int32_t od_graphics_lab_metal_create_vertices(
    od_graphics_lab_metal *handle, uint32_t objectId, const uint8_t *bytes, size_t length) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context != nil && context.lost) return ODMetalCommandFailed;
        if (context == nil || objectId == 0 || bytes == NULL || length != 36 || context.vertices != nil ||
            objectId == context.vertexShaderId || objectId == context.pixelShaderId) return ODMetalInvalidArgument;
        BOOL failVerticesAllocation = context.failNextVerticesAllocationForTest;
        if (failVerticesAllocation) {
            context.failNextVerticesAllocationForTest = NO;
        }
        id<MTLBuffer> buffer = failVerticesAllocation ? nil :
            [context.device newBufferWithBytes:bytes length:length options:MTLResourceStorageModeShared];
        if (buffer == nil) return ODMetalAllocation;
        [context.probe recordSDKObject:buffer bit:2u];
        context.vertices = buffer;
        context.verticesId = objectId;
        return ODMetalOK;
    }
}

int32_t od_graphics_lab_metal_create_shader(
    od_graphics_lab_metal *handle, uint32_t objectId, uint32_t stage,
    const uint8_t *tokenBytes, size_t tokenLength,
    const uint8_t *mslBytes, size_t mslLength) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context != nil && context.lost) return ODMetalCommandFailed;
        if (context == nil || objectId == 0 ||
            (stage != 3 && stage != 4) || tokenBytes == NULL || tokenLength == 0 || tokenLength > 4096 ||
            mslBytes == NULL || mslLength == 0 || mslLength > 65536) return ODMetalInvalidArgument;
        if (objectId == context.verticesId ||
            (stage == 3 && objectId == context.pixelShaderId) ||
            (stage == 4 && objectId == context.vertexShaderId)) return ODMetalInvalidArgument;
        if ((stage == 3 && context.vertexShader != nil) || (stage == 4 && context.pixelShader != nil)) {
            return ODMetalInvalidArgument;
        }
        ODGraphicsLabMetalShaderEntry *cached = stage == 3 ? context.vertexCache : context.pixelCache;
        BOOL compiled = NO;
        ODGraphicsLabMetalPreparationStatus preparation = ODGraphicsLabMetalPreparationOK;
        ODGraphicsLabMetalShaderEntry *shader = nil;
        if (ODShaderMatchesBytes(cached, tokenBytes, tokenLength, mslBytes, mslLength, 0, stage)) {
            shader = cached;
        } else {
            NSData *tokens = ODTakePreparationFailure(context, 1, 1) == 1 ? nil :
                [NSData dataWithBytes:tokenBytes length:tokenLength];
            NSData *msl = ODTakePreparationFailure(context, 2, 2) == 2 ? nil :
                [NSData dataWithBytes:mslBytes length:mslLength];
            if (tokens == nil || msl == nil) {
                preparation = ODGraphicsLabMetalPreparationAllocation;
            } else {
                NSError *error = nil;
                shader = ODGraphicsLabMetalCompileShader(
                    context.device, tokens, msl, 0, stage, nil, context,
                    &compiled,
                    &preparation, &error);
                if (shader == nil && preparation == ODGraphicsLabMetalPreparationCompile) {
                    if (error != nil) fprintf(stderr, "graphics-lab Metal shader compile failed: %s\n",
                                              error.localizedDescription.UTF8String ?: "unknown Metal error");
                    else fprintf(stderr, "graphics-lab Metal shader compile failed or function type mismatch\n");
                }
            }
        }
        if (shader == nil) {
            return preparation == ODGraphicsLabMetalPreparationAllocation ? ODMetalAllocation : ODMetalCompile;
        }
        if (compiled) {
            shader.probe = context.probe;
            [context.probe recordCreated:stage == 3 ? 1 : 2];
        }
        if (stage == 3) {
            context.vertexCache = shader;
            context.vertexShader = shader;
            context.vertexShaderId = objectId;
        } else {
            context.pixelCache = shader;
            context.pixelShader = shader;
            context.pixelShaderId = objectId;
        }
        return ODMetalOK;
    }
}

int32_t od_graphics_lab_metal_destroy_resource(
    od_graphics_lab_metal *handle, uint32_t objectId, uint32_t kind) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context == nil || objectId == 0) return ODMetalInvalidArgument;
        if (kind == 2 && context.vertices != nil && context.verticesId == objectId) {
            context.vertices = nil;
            context.verticesId = 0;
        } else if (kind == 3 && context.vertexShader != nil && context.vertexShaderId == objectId) {
            context.vertexShader = nil;
            context.vertexShaderId = 0;
        } else if (kind == 4 && context.pixelShader != nil && context.pixelShaderId == objectId) {
            context.pixelShader = nil;
            context.pixelShaderId = 0;
        } else {
            return ODMetalInvalidArgument;
        }
        return ODMetalOK;
    }
}

int32_t od_graphics_lab_metal_draw(
    od_graphics_lab_metal *handle, uint32_t verticesId, uint32_t vertexShaderId,
    uint32_t pixelShaderId, uint32_t clockwiseFront, uint64_t eventValue,
    uint32_t timeoutMs, od_graphics_lab_metal_facts *facts) {
    @autoreleasepool {
        dispatch_time_t deadline = ODDeadline(timeoutMs);
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context != nil && context.lost) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalCommandFailed);
            return ODMetalCommandFailed;
        }
        if (context == nil || context.texture == nil || context.vertices == nil ||
            context.vertexShader == nil || context.pixelShader == nil || eventValue == 0 || timeoutMs == 0 ||
            clockwiseFront != 1 || verticesId != context.verticesId ||
            vertexShaderId != context.vertexShaderId || pixelShaderId != context.pixelShaderId ||
            eventValue <= context.event.signaledValue) {
            ODSetFacts(facts, context == nil || context.event == nil ? 0 : context.event.signaledValue,
                       ODMetalInvalidArgument);
            return ODMetalInvalidArgument;
        }

        NSError *error = nil;
        BOOL created = NO;
        ODGraphicsLabMetalPreparationStatus preparation = ODGraphicsLabMetalPreparationOK;
        ODGraphicsLabMetalPipelineEntry *pipeline = nil;
        uint64_t vertexHint = context.vertexShader.keyHint;
        uint64_t pixelHint = context.pixelShader.keyHint;
        if (ODPipelineMatches(context.pipeline, context.vertexShader, context.pixelShader,
                              vertexHint, pixelHint, 0, clockwiseFront != 0)) {
            pipeline = context.pipeline;
        } else {
            pipeline = ODGraphicsLabMetalCreatePipeline(
                context.device, context.vertexShader, context.pixelShader,
                vertexHint, pixelHint, 0, clockwiseFront != 0, nil, context,
                &created, &preparation, &error);
        }
        if (pipeline == nil) {
            if (preparation == ODGraphicsLabMetalPreparationCompile) {
                if (error != nil) fprintf(stderr, "graphics-lab Metal pipeline creation failed: %s\n",
                                          error.localizedDescription.UTF8String ?: "unknown Metal error");
                else fprintf(stderr, "graphics-lab Metal pipeline creation failed\n");
            }
            int32_t status = preparation == ODGraphicsLabMetalPreparationAllocation ? ODMetalAllocation : ODMetalCompile;
            ODSetFacts(facts, context.event.signaledValue, status);
            return status;
        }
        if (created) {
            pipeline.probe = context.probe;
            [context.probe recordCreated:3];
        }
        context.pipeline = pipeline;
        if (dispatch_time(DISPATCH_TIME_NOW, 0) > deadline) {
            context.lost = YES;
            ODSetFacts(facts, context.event.signaledValue, ODMetalTimeout);
            return ODMetalTimeout;
        }

        id<MTLCommandBuffer> commandBuffer = ODCommandBuffer(context);
        if (commandBuffer == nil) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalAllocation);
            return ODMetalAllocation;
        }
        uint32_t failDescriptor = ODTakePreparationFailure(context, 12, 12);
        MTLRenderPassDescriptor *pass = failDescriptor == 12 ? nil :
            [MTLRenderPassDescriptor renderPassDescriptor];
        if (pass == nil) {
            ODSetFacts(facts, context.event.signaledValue, ODMetalAllocation);
            return ODMetalAllocation;
        }
        pass.colorAttachments[0].texture = context.texture;
        pass.colorAttachments[0].loadAction = MTLLoadActionLoad;
        pass.colorAttachments[0].storeAction = MTLStoreActionStore;
        id<MTLRenderCommandEncoder> encoder = [commandBuffer renderCommandEncoderWithDescriptor:pass];
        if (encoder == nil) {
            context.lost = YES;
            ODSetFacts(facts, context.event.signaledValue, ODMetalEncoding);
            return ODMetalEncoding;
        }
        [encoder setRenderPipelineState:pipeline.state];
        [encoder setVertexBuffer:context.vertices offset:0 atIndex:0];
        [encoder setFrontFacingWinding:MTLWindingClockwise];
        [encoder setCullMode:MTLCullModeBack];
        [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
        [encoder endEncoding];
        [commandBuffer encodeSignalEvent:context.event value:eventValue];
        int32_t status = ODSubmitAndWait(context, commandBuffer, eventValue, deadline, facts);
        if (status == ODMetalOK) ODSetFacts(facts, context.event.signaledValue, status);
        return status;
    }
}

// Internal, per-context fault injection used only by od-host unit tests.
void od_graphics_lab_metal_fail_next_target_allocation_for_test(od_graphics_lab_metal *handle) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context != nil) context.failNextTargetAllocationForTest = YES;
    }
}

void od_graphics_lab_metal_fail_next_present_staging_allocation_for_test(od_graphics_lab_metal *handle) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context != nil) context.failNextPresentStagingAllocationForTest = YES;
    }
}

void od_graphics_lab_metal_fail_next_vertices_allocation_for_test(od_graphics_lab_metal *handle) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context != nil) context.failNextVerticesAllocationForTest = YES;
    }
}

void od_graphics_lab_metal_fail_next_command_buffer_for_test(od_graphics_lab_metal *handle) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context == nil || context.lifecycleLock == nil) return;
        [context.lifecycleLock lock];
        context.failNextCommandBufferForTest = YES;
        [context.lifecycleLock unlock];
    }
}

void od_graphics_lab_metal_fail_next_preparation_for_test(
    od_graphics_lab_metal *handle, uint32_t site) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context == nil || context.lifecycleLock == nil || site == 0 || site > 15) return;
        [context.lifecycleLock lock];
        context.failNextPreparationSiteForTest = site;
        [context.lifecycleLock unlock];
    }
}

void *od_graphics_lab_metal_probe_new_for_test(void) {
    @autoreleasepool {
        void *result = NULL;
        ODGraphicsLabMetalProbe *probe = [ODGraphicsLabMetalProbe new];
        if (probe != nil && probe.lock != nil) result = (__bridge_retained void *)probe;
        return result;
    }
}

void od_graphics_lab_metal_probe_drop_for_test(void *opaqueProbe) {
    @autoreleasepool {
        if (opaqueProbe != NULL) (void)CFBridgingRelease(opaqueProbe);
    }
}

int32_t od_graphics_lab_metal_create_observed_for_test(
    od_graphics_lab_metal **outContext, uint32_t failureSite, void *opaqueProbe) {
    @autoreleasepool {
        if (opaqueProbe == NULL) {
            if (outContext != NULL) *outContext = NULL;
            return ODMetalInvalidArgument;
        }
        ODGraphicsLabMetalProbe *probe = (__bridge ODGraphicsLabMetalProbe *)opaqueProbe;
        if (probe.lock == nil) {
            if (outContext != NULL) *outContext = NULL;
            return ODMetalAllocation;
        }
        return ODCreateContext(outContext, failureSite, probe);
    }
}

uint32_t od_graphics_lab_metal_probe_read_for_test(void *opaqueProbe, uint32_t field) {
    @autoreleasepool {
        if (opaqueProbe == NULL) return 0;
        ODGraphicsLabMetalProbe *probe = (__bridge ODGraphicsLabMetalProbe *)opaqueProbe;
        return [probe readField:field];
    }
}

uint32_t od_graphics_lab_metal_bindings_for_test(od_graphics_lab_metal *handle) {
    @autoreleasepool {
        ODGraphicsLabMetalContext *context = ODContext(handle);
        if (context == nil) return 0;
        uint32_t mask = 0;
        if (context.texture != nil) mask |= 1u << 0;
        if (context.vertices != nil) mask |= 1u << 1;
        if (context.vertexShader != nil) mask |= 1u << 2;
        if (context.pixelShader != nil) mask |= 1u << 3;
        if (context.vertexCache != nil) mask |= 1u << 4;
        if (context.pixelCache != nil) mask |= 1u << 5;
        if (context.pipeline != nil) mask |= 1u << 6;
        return mask;
    }
}
