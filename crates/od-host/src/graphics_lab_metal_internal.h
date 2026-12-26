#ifndef OD_GRAPHICS_LAB_METAL_INTERNAL_H
#define OD_GRAPHICS_LAB_METAL_INTERNAL_H

#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

@class ODGraphicsLabMetalProbe;
@class ODGraphicsLabMetalContext;

typedef enum {
    ODGraphicsLabMetalPreparationOK = 0,
    ODGraphicsLabMetalPreparationAllocation = 1,
    ODGraphicsLabMetalPreparationCompile = 2,
} ODGraphicsLabMetalPreparationStatus;

@interface ODGraphicsLabMetalShaderEntry : NSObject
@property(nonatomic, strong) ODGraphicsLabMetalProbe *probe;
@property(nonatomic, strong) NSData *tokenBytes;
@property(nonatomic, strong) NSData *mslBytes;
@property(nonatomic) uint64_t keyHint;
@property(nonatomic) uint32_t stage;
@property(nonatomic, strong) id<MTLLibrary> library;
@property(nonatomic, strong) id<MTLFunction> function;
@end

@interface ODGraphicsLabMetalPipelineEntry : NSObject
@property(nonatomic, strong) ODGraphicsLabMetalProbe *probe;
@property(nonatomic, strong) NSData *vertexTokenBytes;
@property(nonatomic, strong) NSData *fragmentTokenBytes;
@property(nonatomic, strong) NSData *vertexMslBytes;
@property(nonatomic, strong) NSData *fragmentMslBytes;
@property(nonatomic) uint64_t vertexKeyHint;
@property(nonatomic) uint64_t fragmentKeyHint;
@property(nonatomic) uint64_t pipelineKeyHint;
@property(nonatomic) BOOL clockwiseFront;
@property(nonatomic, strong) id<MTLRenderPipelineState> state;
@end

ODGraphicsLabMetalShaderEntry *ODGraphicsLabMetalCompileShader(
    id<MTLDevice> device, NSData *tokens, NSData *msl, uint64_t hint, uint32_t stage,
    ODGraphicsLabMetalShaderEntry *cached, ODGraphicsLabMetalContext *context,
    BOOL *compiled, ODGraphicsLabMetalPreparationStatus *status, NSError **outError);

ODGraphicsLabMetalPipelineEntry *ODGraphicsLabMetalCreatePipeline(
    id<MTLDevice> device, ODGraphicsLabMetalShaderEntry *vertex,
    ODGraphicsLabMetalShaderEntry *fragment, uint64_t vertexHint, uint64_t fragmentHint,
    uint64_t pipelineHint, BOOL clockwiseFront, ODGraphicsLabMetalPipelineEntry *cached,
    ODGraphicsLabMetalContext *context, BOOL *created, ODGraphicsLabMetalPreparationStatus *status,
    NSError **outError);

#endif
