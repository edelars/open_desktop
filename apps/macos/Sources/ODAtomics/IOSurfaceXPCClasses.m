#import <Foundation/Foundation.h>
@import IOSurface.ObjC;
#import "IOSurfaceXPCClasses.h"

void od_xpc_allow_surface_arrays(void *raw) {
    NSXPCInterface *interface = (__bridge NSXPCInterface *)raw;
    NSSet *classes = [NSSet setWithObjects:[NSArray class], [IOSurface class], nil];
    [interface setClasses:classes forSelector:NSSelectorFromString(@"offerSurface:generation:reply:") argumentIndex:0 ofReply:NO];
    [interface setClasses:classes forSelector:NSSelectorFromString(@"releaseSurfaceWithReply:") argumentIndex:0 ofReply:YES];
    [interface setClasses:classes forSelector:NSSelectorFromString(@"installPool:surfaces:reply:") argumentIndex:1 ofReply:NO];
}
