#ifndef OD_DISPLAY_MINIPORT_H
#define OD_DISPLAY_MINIPORT_H

#define DXGKDDI_INTERFACE_VERSION DXGKDDI_INTERFACE_VERSION_WIN8

#include <ntddk.h>
#include <dispmprt.h>
#include "odfb.h"
#include "resize.h"

#define OD_CHILD_UID 0u
#define OD_SOURCE_ID 0u
#define OD_BAR0_BYTES 0x1000u
#define OD_BAR1_APERTURE_BYTES 0x04000000u
#define OD_FRAMEBUFFER_BYTES 0x02400000u
#define OD_POLL_PERIOD_MS 100u
#define OD_POOL_TAG 'dOFO'

typedef struct _OD_SCREEN {
    OD_DEVICE device;
    BOOLEAN visible;
    PVOID framebuffer_mapping;
    PHYSICAL_ADDRESS framebuffer_physical;
    volatile uint32_t *framebuffer;
    PUCHAR shadow;
    PUCHAR candidate;
    SIZE_T shadow_bytes;
    UINT shadow_width;
    UINT shadow_height;
} OD_SCREEN;

typedef struct _OD_ADAPTER {
    PDEVICE_OBJECT physical_device;
    DXGKRNL_INTERFACE dxgk;
    PHYSICAL_ADDRESS highest_physical_address;
    UINT screen_count;

    FAST_MUTEX device_mutex;
    BOOLEAN started;
    BOOLEAN stopping;
    BOOLEAN powered;
    volatile LONG system_display_enabled;
    UINT system_display_width;
    UINT system_display_height;
    UINT system_display_stride;
    KEVENT poll_stop;
    HANDLE poll_thread_handle;

    PUCHAR registers;
    PHYSICAL_ADDRESS registers_physical;
    OD_SCREEN screens[2];
    INT cursor_x;
    INT cursor_y;
    BOOLEAN cursor_requested_visible;
    PUCHAR cursor_pixels;
    SIZE_T cursor_bytes;
    UINT cursor_width;
    UINT cursor_height;
    UINT cursor_pitch;
    UINT cursor_hot_x;
    UINT cursor_hot_y;
} OD_ADAPTER;

NTSTATUS APIENTRY OdAddDevice(PDEVICE_OBJECT PhysicalDeviceObject,
                              PVOID *MiniportDeviceContext);
NTSTATUS APIENTRY OdStartDevice(CONST PVOID MiniportDeviceContext,
                                PDXGK_START_INFO DxgkStartInfo,
                                PDXGKRNL_INTERFACE DxgkInterface,
                                PULONG NumberOfVideoPresentSources,
                                PULONG NumberOfChildren);
NTSTATUS APIENTRY OdStopDevice(CONST PVOID MiniportDeviceContext);
NTSTATUS APIENTRY OdStopDeviceAndReleasePostDisplayOwnership(
    PVOID MiniportDeviceContext, D3DDDI_VIDEO_PRESENT_TARGET_ID TargetId,
    PDXGK_DISPLAY_INFORMATION DisplayInfo);
NTSTATUS APIENTRY OdRemoveDevice(CONST PVOID MiniportDeviceContext);
NTSTATUS APIENTRY OdQueryChildRelations(CONST PVOID MiniportDeviceContext,
                                        PDXGK_CHILD_DESCRIPTOR ChildRelations,
                                        ULONG ChildRelationsSize);
NTSTATUS APIENTRY OdQueryChildStatus(CONST PVOID MiniportDeviceContext,
                                     PDXGK_CHILD_STATUS ChildStatus,
                                     BOOLEAN NonDestructiveOnly);
NTSTATUS APIENTRY OdQueryDeviceDescriptor(CONST PVOID MiniportDeviceContext,
                                          ULONG ChildUid,
                                          PDXGK_DEVICE_DESCRIPTOR DeviceDescriptor);
NTSTATUS APIENTRY OdQueryAdapterInfo(CONST PVOID MiniportDeviceContext,
                                     CONST DXGKARG_QUERYADAPTERINFO *Query);
NTSTATUS APIENTRY OdSetPointerPosition(CONST PVOID MiniportDeviceContext,
                                       CONST DXGKARG_SETPOINTERPOSITION *Position);
NTSTATUS APIENTRY OdSetPointerShape(CONST PVOID MiniportDeviceContext,
                                    CONST DXGKARG_SETPOINTERSHAPE *Shape);
NTSTATUS APIENTRY OdSetVidPnSourceVisibility(CONST PVOID MiniportDeviceContext,
                                             CONST DXGKARG_SETVIDPNSOURCEVISIBILITY *Visibility);
NTSTATUS APIENTRY OdPresentDisplayOnly(CONST PVOID MiniportDeviceContext,
                                       CONST DXGKARG_PRESENT_DISPLAYONLY *Present);
NTSTATUS APIENTRY OdEscape(CONST PVOID MiniportDeviceContext,
                           CONST DXGKARG_ESCAPE *Escape);

NTSTATUS OdApplyMode(OD_ADAPTER *Adapter, UINT SourceId, UINT Width, UINT Height);
NTSTATUS OdDisableSource(OD_ADAPTER *Adapter, UINT SourceId);

DXGKDDI_ISSUPPORTEDVIDPN OdIsSupportedVidPn;
DXGKDDI_RECOMMENDFUNCTIONALVIDPN OdRecommendFunctionalVidPn;
DXGKDDI_ENUMVIDPNCOFUNCMODALITY OdEnumVidPnCofuncModality;
DXGKDDI_COMMITVIDPN OdCommitVidPn;
DXGKDDI_UPDATEACTIVEVIDPNPRESENTPATH OdUpdateActiveVidPnPresentPath;
DXGKDDI_RECOMMENDMONITORMODES OdRecommendMonitorModes;
DXGKDDI_QUERYVIDPNHWCAPABILITY OdQueryVidPnHardwareCapability;

#endif
