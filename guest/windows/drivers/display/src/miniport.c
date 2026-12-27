#include <ntifs.h>
#include "miniport.h"

#define OD_RECT_LIMIT 4096u
#define OD_PRESENT_BYTES_PER_PIXEL 4u
#define OD_CAP_SECOND_SCREEN (1u << 3)
#define OD_CAP_CURSOR (1u << 2)
#define OD_FB_BASE_LO 0x018u
#define OD_FB_BASE_HI 0x01cu
#define OD_CAPS 0x008u
#define OD_ACTIVE_WIDTH 0x060u
#define OD_ACTIVE_HEIGHT 0x064u
#define OD_ACTIVE_FORMAT 0x068u
#define OD_STRIDE 0x06cu
#define OD_STATUS 0x070u
#define OD_FRAME_GENERATION 0x080u
#define OD_FORMAT_BGRX8888 1u
#define OD_TARGET_UNINITIALIZED ((D3DDDI_VIDEO_PRESENT_TARGET_ID)0xFFFFFFFFu)

#ifndef DXGK_ALL_VIDPN_SOURCES
#define DXGK_ALL_VIDPN_SOURCES ((D3DDDI_VIDEO_PRESENT_SOURCE_ID)0xFFFFFFFFu)
#endif

static OD_ADAPTER *OdAdapterFromHandle(CONST PVOID Handle)
{
    return (OD_ADAPTER *)Handle;
}

static BOOLEAN OdRangeInside(LONG Left, LONG Top, LONG Right, LONG Bottom,
                             UINT Width, UINT Height)
{
    return Left >= 0 && Top >= 0 && Right > Left && Bottom > Top &&
           (UINT)Right <= Width && (UINT)Bottom <= Height;
}

static BOOLEAN OdValidMove(CONST D3DKMT_MOVE_RECT *Move, UINT Width, UINT Height)
{
    LONGLONG DestWidth;
    LONGLONG DestHeight;
    LONGLONG SourceRight;
    LONGLONG SourceBottom;

    if (!OdRangeInside(Move->DestRect.left, Move->DestRect.top,
                       Move->DestRect.right, Move->DestRect.bottom,
                       Width, Height) || Move->SourcePoint.x < 0 ||
        Move->SourcePoint.y < 0) {
        return FALSE;
    }
    DestWidth = (LONGLONG)Move->DestRect.right - Move->DestRect.left;
    DestHeight = (LONGLONG)Move->DestRect.bottom - Move->DestRect.top;
    SourceRight = (LONGLONG)Move->SourcePoint.x + DestWidth;
    SourceBottom = (LONGLONG)Move->SourcePoint.y + DestHeight;
    return SourceRight <= Width && SourceBottom <= Height;
}

static BOOLEAN OdValidDirtyRect(CONST RECT *Rect, UINT Width, UINT Height)
{
    return OdRangeInside(Rect->left, Rect->top, Rect->right, Rect->bottom,
                         Width, Height);
}

static uint32_t OdIoRead(void *Context, uint32_t Offset)
{
    OD_ADAPTER *Adapter = (OD_ADAPTER *)Context;
    if (Adapter == NULL || Adapter->registers == NULL ||
        Offset > OD_BAR0_BYTES - sizeof(ULONG) || (Offset & 3u) != 0) {
        return 0;
    }
    return READ_REGISTER_ULONG((volatile ULONG *)(Adapter->registers + Offset));
}

static void OdIoWrite(void *Context, uint32_t Offset, uint32_t Value)
{
    OD_ADAPTER *Adapter = (OD_ADAPTER *)Context;
    if (Adapter == NULL || Adapter->registers == NULL ||
        Offset > OD_BAR0_BYTES - sizeof(ULONG) || (Offset & 3u) != 0) {
        return;
    }
    WRITE_REGISTER_ULONG((volatile ULONG *)(Adapter->registers + Offset), Value);
}

static void OdIoBarrier(void *Context)
{
    UNREFERENCED_PARAMETER(Context);
    KeMemoryBarrier();
}

static BOOLEAN OdCanAccessDevice(CONST OD_ADAPTER *Adapter)
{
    return Adapter->started && Adapter->powered && !Adapter->stopping;
}

static BOOLEAN OdRestoreCachedStateLocked(OD_ADAPTER *Adapter)
{
    UINT Index;
    BOOLEAN CursorVisible;

    if (!Adapter->started || !Adapter->powered || Adapter->stopping) {
        return FALSE;
    }
    if (Adapter->screen_count == 2 && !OdRestoreSecondary(&Adapter->screens[1].device)) {
        return FALSE;
    }
    for (Index = 0; Index < Adapter->screen_count; ++Index) {
        OD_SCREEN *Screen = &Adapter->screens[Index];
        if (Screen->device.active_valid) {
            if (Screen->visible) {
                if (Screen->shadow != NULL &&
                    !OdPresent(&Screen->device, Screen->shadow,
                               Screen->shadow_width * OD_PRESENT_BYTES_PER_PIXEL)) {
                    return FALSE;
                }
            } else if (!OdBlank(&Screen->device)) {
                return FALSE;
            }
        }
    }
    if (Adapter->cursor_pixels != NULL) {
        if (!OdCursorShape(&Adapter->screens[0].device, Adapter->cursor_pixels,
                           Adapter->cursor_width, Adapter->cursor_height,
                           Adapter->cursor_pitch, Adapter->cursor_hot_x,
                           Adapter->cursor_hot_y)) {
            return FALSE;
        }
        CursorVisible = Adapter->screens[0].visible && Adapter->cursor_requested_visible;
        if (!OdCursorPosition(&Adapter->screens[0].device, Adapter->cursor_x,
                              Adapter->cursor_y, CursorVisible)) {
            return FALSE;
        }
        Adapter->screens[0].device.cursor_visible = CursorVisible;
    }
    Adapter->screens[0].device.reset_pending = 0;
    return TRUE;
}

static BOOLEAN OdFindBars(PCM_RESOURCE_LIST Resources, PHYSICAL_ADDRESS *Bar0,
                          PHYSICAL_ADDRESS FrameBars[2], UINT *FrameBarCount)
{
    BOOLEAN FoundBar0 = FALSE;
    PCM_FULL_RESOURCE_DESCRIPTOR Full;
    ULONG DescriptorIndex;
    UINT Count = 0;

    if (Resources == NULL || Resources->Count != 1 || Bar0 == NULL ||
        FrameBars == NULL || FrameBarCount == NULL) {
        return FALSE;
    }

    Full = &Resources->List[0];
    for (DescriptorIndex = 0;
         DescriptorIndex < Full->PartialResourceList.Count;
         ++DescriptorIndex) {
        PCM_PARTIAL_RESOURCE_DESCRIPTOR Descriptor =
            &Full->PartialResourceList.PartialDescriptors[DescriptorIndex];
        ULONGLONG Length;

        if (Descriptor->Type != CmResourceTypeMemory) {
            continue;
        }
        Length = Descriptor->u.Memory.Length;
        if (Length == OD_BAR0_BYTES) {
            if (FoundBar0) {
                return FALSE;
            }
            *Bar0 = Descriptor->u.Memory.Start;
            FoundBar0 = TRUE;
        } else if (Length == OD_BAR1_APERTURE_BYTES) {
            if (Count >= 2) {
                return FALSE;
            }
            FrameBars[Count++] = Descriptor->u.Memory.Start;
        }
    }
    if (!FoundBar0 || Count == 0 || Bar0->QuadPart < 0 ||
        ((ULONGLONG)Bar0->QuadPart & (OD_BAR0_BYTES - 1u)) != 0 ||
        (ULONGLONG)Bar0->QuadPart > MAXULONGLONG - OD_BAR0_BYTES) {
        return FALSE;
    }
    for (UINT Index = 0; Index < Count; ++Index) {
        ULONGLONG FrameEnd;
        if (FrameBars[Index].QuadPart < 0 ||
            ((ULONGLONG)FrameBars[Index].QuadPart &
             (OD_BAR1_APERTURE_BYTES - 1u)) != 0 ||
            (ULONGLONG)FrameBars[Index].QuadPart >
                MAXULONGLONG - OD_BAR1_APERTURE_BYTES) {
            return FALSE;
        }
        FrameEnd = (ULONGLONG)FrameBars[Index].QuadPart + OD_BAR1_APERTURE_BYTES;
        if (!((ULONGLONG)Bar0->QuadPart + OD_BAR0_BYTES <=
                  (ULONGLONG)FrameBars[Index].QuadPart ||
              FrameEnd <= (ULONGLONG)Bar0->QuadPart)) {
            return FALSE;
        }
        if (Index != 0) {
            ULONGLONG FirstEnd = (ULONGLONG)FrameBars[0].QuadPart +
                                 OD_BAR1_APERTURE_BYTES;
            if (!((ULONGLONG)FrameBars[Index].QuadPart >= FirstEnd ||
                  FrameEnd <= (ULONGLONG)FrameBars[0].QuadPart)) {
                return FALSE;
            }
        }
    }
    *FrameBarCount = Count;
    return TRUE;
}

static VOID OdPollThread(PVOID Context)
{
    OD_ADAPTER *Adapter = (OD_ADAPTER *)Context;
    LARGE_INTEGER Timeout;
    NTSTATUS WaitStatus;

    Timeout.QuadPart = -((LONGLONG)OD_POLL_PERIOD_MS * 10 * 1000);
    for (;;) {
        WaitStatus = KeWaitForSingleObject(&Adapter->poll_stop, Executive,
                                           KernelMode, FALSE, &Timeout);
        if (WaitStatus == STATUS_SUCCESS) {
            break;
        }
        if (WaitStatus != STATUS_TIMEOUT) {
            continue;
        }
        ExAcquireFastMutex(&Adapter->device_mutex);
        if (Adapter->started && Adapter->powered && !Adapter->stopping) {
            if (OdPoll(&Adapter->screens[0].device) && Adapter->screens[0].device.reset_pending) {
                OdRestoreCachedStateLocked(Adapter);
            }
        }
        ExReleaseFastMutex(&Adapter->device_mutex);
    }
    PsTerminateSystemThread(STATUS_SUCCESS);
}

static NTSTATUS OdStartPolling(OD_ADAPTER *Adapter)
{
    OBJECT_ATTRIBUTES Attributes;
    HANDLE ThreadHandle = NULL;
    NTSTATUS Status;

    KeClearEvent(&Adapter->poll_stop);
    InitializeObjectAttributes(&Attributes, NULL, OBJ_KERNEL_HANDLE, NULL, NULL);
    Status = PsCreateSystemThread(&ThreadHandle, THREAD_ALL_ACCESS, &Attributes,
                                  NULL, NULL, OdPollThread, Adapter);
    if (!NT_SUCCESS(Status)) {
        KeSetEvent(&Adapter->poll_stop, IO_NO_INCREMENT, FALSE);
        return Status;
    }
    Adapter->poll_thread_handle = ThreadHandle;
    return STATUS_SUCCESS;
}

static VOID OdStopPolling(OD_ADAPTER *Adapter)
{
    if (Adapter->poll_thread_handle != NULL) {
        KeSetEvent(&Adapter->poll_stop, IO_NO_INCREMENT, FALSE);
        ZwWaitForSingleObject(Adapter->poll_thread_handle, FALSE, NULL);
        ZwClose(Adapter->poll_thread_handle);
        Adapter->poll_thread_handle = NULL;
    }
}

static VOID OdReleaseDeviceResources(OD_ADAPTER *Adapter)
{
    INT Index;
    for (Index = 1; Index >= 0; --Index) {
        OD_SCREEN *Screen = &Adapter->screens[Index];
        if (Screen->device.started) {
            if (Adapter->powered) {
                OdStop(&Screen->device);
            } else {
                Screen->device.started = 0;
                Screen->device.active_valid = 0;
                Screen->device.cursor_visible = 0;
            }
        }
        Screen->visible = FALSE;
        if (Screen->shadow != NULL) {
            ExFreePoolWithTag(Screen->shadow, OD_POOL_TAG);
            Screen->shadow = NULL;
            Screen->shadow_bytes = 0;
            Screen->shadow_width = 0;
            Screen->shadow_height = 0;
        }
        if (Screen->candidate != NULL) {
            ExFreePoolWithTag(Screen->candidate, OD_POOL_TAG);
            Screen->candidate = NULL;
        }
        if (Screen->framebuffer_mapping != NULL) {
            MmUnmapIoSpace(Screen->framebuffer_mapping, OD_FRAMEBUFFER_BYTES);
            Screen->framebuffer_mapping = NULL;
            Screen->framebuffer = NULL;
        }
    }
    Adapter->started = FALSE;
    Adapter->screen_count = 0;
    Adapter->screens[0].visible = FALSE;
    Adapter->screens[1].visible = FALSE;
    if (Adapter->cursor_pixels != NULL) {
        ExFreePoolWithTag(Adapter->cursor_pixels, OD_POOL_TAG);
        Adapter->cursor_pixels = NULL;
        Adapter->cursor_bytes = 0;
        Adapter->cursor_width = 0;
        Adapter->cursor_height = 0;
        Adapter->cursor_pitch = 0;
    }
    if (Adapter->registers != NULL) {
        MmUnmapIoSpace(Adapter->registers, OD_BAR0_BYTES);
        Adapter->registers = NULL;
    }
}

NTSTATUS APIENTRY OdAddDevice(PDEVICE_OBJECT PhysicalDeviceObject,
                              PVOID *MiniportDeviceContext)
{
    OD_ADAPTER *Adapter;

    if (PhysicalDeviceObject == NULL || MiniportDeviceContext == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    *MiniportDeviceContext = NULL;
    Adapter = (OD_ADAPTER *)ExAllocatePool2(POOL_FLAG_NON_PAGED,
                                            sizeof(*Adapter), OD_POOL_TAG);
    if (Adapter == NULL) {
        return STATUS_NO_MEMORY;
    }
    RtlZeroMemory(Adapter, sizeof(*Adapter));
    Adapter->physical_device = PhysicalDeviceObject;
    ExInitializeFastMutex(&Adapter->device_mutex);
    KeInitializeEvent(&Adapter->poll_stop, NotificationEvent, TRUE);
    *MiniportDeviceContext = Adapter;
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY OdStartDevice(CONST PVOID MiniportDeviceContext,
                                PDXGK_START_INFO DxgkStartInfo,
                                PDXGKRNL_INTERFACE DxgkInterface,
                                PULONG NumberOfVideoPresentSources,
                                PULONG NumberOfChildren)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    DXGK_DEVICE_INFO DeviceInfo;
    PHYSICAL_ADDRESS Bar0 = { 0 };
    PHYSICAL_ADDRESS FrameBars[2] = { 0 };
    UINT FrameBarCount = 0;
    ULONGLONG PrimaryFrameBase;
    uint32_t Caps;
    OD_IO Io0;
    OD_IO Io1;
    NTSTATUS Status;

    UNREFERENCED_PARAMETER(DxgkStartInfo);
    if (Adapter == NULL || DxgkInterface == NULL ||
        NumberOfVideoPresentSources == NULL || NumberOfChildren == NULL ||
        DxgkInterface->DxgkCbGetDeviceInformation == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    InterlockedExchange(&Adapter->system_display_enabled, 0);
    *NumberOfVideoPresentSources = 0;
    *NumberOfChildren = 0;

    ExAcquireFastMutex(&Adapter->device_mutex);
    if (Adapter->started) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_DEVICE_BUSY;
    }
    ExReleaseFastMutex(&Adapter->device_mutex);

    RtlZeroMemory(&DeviceInfo, sizeof(DeviceInfo));
    Status = DxgkInterface->DxgkCbGetDeviceInformation(
        DxgkInterface->DeviceHandle, &DeviceInfo);
    if (!NT_SUCCESS(Status)) {
        return Status;
    }
    if (!OdFindBars(DeviceInfo.TranslatedResourceList, &Bar0, FrameBars,
                    &FrameBarCount)) {
        return STATUS_DEVICE_CONFIGURATION_ERROR;
    }

    Adapter->registers_physical = Bar0;
    Adapter->highest_physical_address = DeviceInfo.HighestPhysicalAddress;
    Adapter->registers = (PUCHAR)MmMapIoSpaceEx(Bar0, OD_BAR0_BYTES, PAGE_READWRITE | PAGE_NOCACHE);
    if (Adapter->registers == NULL) {
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    Caps = OdIoRead(Adapter, OD_CAPS);
    PrimaryFrameBase = (ULONGLONG)OdIoRead(Adapter, OD_FB_BASE_LO) |
                       ((ULONGLONG)OdIoRead(Adapter, OD_FB_BASE_HI) << 32);
    if ((Caps & OD_CAP_SECOND_SCREEN) != 0) {
        if (FrameBarCount != 2) {
            OdReleaseDeviceResources(Adapter);
            return STATUS_DEVICE_CONFIGURATION_ERROR;
        }
        if ((ULONGLONG)FrameBars[1].QuadPart == PrimaryFrameBase) {
            PHYSICAL_ADDRESS Swap = FrameBars[0];
            FrameBars[0] = FrameBars[1];
            FrameBars[1] = Swap;
        } else if ((ULONGLONG)FrameBars[0].QuadPart != PrimaryFrameBase) {
            OdReleaseDeviceResources(Adapter);
            return STATUS_DEVICE_CONFIGURATION_ERROR;
        }
    } else if (FrameBarCount != 1 ||
               (ULONGLONG)FrameBars[0].QuadPart != PrimaryFrameBase) {
        OdReleaseDeviceResources(Adapter);
        return STATUS_DEVICE_CONFIGURATION_ERROR;
    }
    Adapter->screens[0].framebuffer_physical = FrameBars[0];
    Adapter->screens[0].framebuffer_mapping = MmMapIoSpaceEx(
        FrameBars[0], OD_FRAMEBUFFER_BYTES, PAGE_READWRITE | PAGE_NOCACHE);
    if (Adapter->screens[0].framebuffer_mapping == NULL) {
        OdReleaseDeviceResources(Adapter);
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    Adapter->screens[0].framebuffer = (volatile uint32_t *)Adapter->screens[0].framebuffer_mapping;
    Adapter->powered = TRUE;

    RtlZeroMemory(&Io0, sizeof(Io0));
    Io0.context = Adapter;
    Io0.read = OdIoRead;
    Io0.write = OdIoWrite;
    Io0.barrier = OdIoBarrier;
    Io0.frame = Adapter->screens[0].framebuffer;
    Io0.physical = (uint64_t)FrameBars[0].QuadPart;
    Io0.size = OD_FRAMEBUFFER_BYTES;

    RtlZeroMemory(&Adapter->screens[0].device, sizeof(Adapter->screens[0].device));
    if (!OdStart(&Adapter->screens[0].device, &Io0)) {
        OdReleaseDeviceResources(Adapter);
        return STATUS_DEVICE_CONFIGURATION_ERROR;
    }
    Adapter->screen_count = 1;
    if ((Adapter->screens[0].device.caps & OD_CAP_SECOND_SCREEN) != 0) {
        if (FrameBarCount != 2) {
            OdReleaseDeviceResources(Adapter);
            return STATUS_DEVICE_CONFIGURATION_ERROR;
        }
        Adapter->screens[1].framebuffer_physical = FrameBars[1];
        Adapter->screens[1].framebuffer_mapping = MmMapIoSpaceEx(
            FrameBars[1], OD_FRAMEBUFFER_BYTES, PAGE_READWRITE | PAGE_NOCACHE);
        if (Adapter->screens[1].framebuffer_mapping == NULL) {
            OdReleaseDeviceResources(Adapter);
            return STATUS_INSUFFICIENT_RESOURCES;
        }
        Adapter->screens[1].framebuffer =
            (volatile uint32_t *)Adapter->screens[1].framebuffer_mapping;
        RtlZeroMemory(&Io1, sizeof(Io1));
        Io1.context = Adapter;
        Io1.read = OdIoRead;
        Io1.write = OdIoWrite;
        Io1.barrier = OdIoBarrier;
        Io1.frame = Adapter->screens[1].framebuffer;
        Io1.physical = (uint64_t)FrameBars[1].QuadPart;
        Io1.size = OD_FRAMEBUFFER_BYTES;
        if (!OdStartSecondary(&Adapter->screens[1].device,
                              &Adapter->screens[0].device, &Io1)) {
            OdReleaseDeviceResources(Adapter);
            return STATUS_DEVICE_CONFIGURATION_ERROR;
        }
        Adapter->screen_count = 2;
    }

    ExAcquireFastMutex(&Adapter->device_mutex);
    if (Adapter->started) {
        OdReleaseDeviceResources(Adapter);
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_DEVICE_BUSY;
    }
    Adapter->dxgk = *DxgkInterface;
    Adapter->screens[0].visible = FALSE;
    Adapter->screens[1].visible = FALSE;
    Adapter->cursor_x = 0;
    Adapter->cursor_y = 0;
    Adapter->cursor_requested_visible = FALSE;
    Adapter->started = FALSE;
    Adapter->stopping = FALSE;
    Adapter->powered = TRUE;
    ExReleaseFastMutex(&Adapter->device_mutex);

    Status = OdStartPolling(Adapter);
    if (!NT_SUCCESS(Status)) {
        ExAcquireFastMutex(&Adapter->device_mutex);
        Adapter->stopping = TRUE;
        OdReleaseDeviceResources(Adapter);
        RtlZeroMemory(&Adapter->dxgk, sizeof(Adapter->dxgk));
        ExReleaseFastMutex(&Adapter->device_mutex);
        return Status;
    }
    ExAcquireFastMutex(&Adapter->device_mutex);
    Adapter->started = TRUE;
    ExReleaseFastMutex(&Adapter->device_mutex);
    *NumberOfVideoPresentSources = Adapter->screen_count;
    *NumberOfChildren = Adapter->screen_count;
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY OdStopDevice(CONST PVOID MiniportDeviceContext)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    if (Adapter == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    InterlockedExchange(&Adapter->system_display_enabled, 0);
    ExAcquireFastMutex(&Adapter->device_mutex);
    Adapter->started = FALSE;
    Adapter->stopping = TRUE;
    ExReleaseFastMutex(&Adapter->device_mutex);
    OdStopPolling(Adapter);
    ExAcquireFastMutex(&Adapter->device_mutex);
    OdReleaseDeviceResources(Adapter);
    Adapter->powered = FALSE;
    RtlZeroMemory(&Adapter->dxgk, sizeof(Adapter->dxgk));
    ExReleaseFastMutex(&Adapter->device_mutex);
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY OdStopDeviceAndReleasePostDisplayOwnership(
    PVOID MiniportDeviceContext, D3DDDI_VIDEO_PRESENT_TARGET_ID TargetId,
    PDXGK_DISPLAY_INFORMATION DisplayInfo)
{
    OD_ADAPTER *Adapter = (OD_ADAPTER *)MiniportDeviceContext;
    if (Adapter == NULL || DisplayInfo == NULL || TargetId != OD_CHILD_UID) {
        return STATUS_INVALID_PARAMETER;
    }
    RtlZeroMemory(DisplayInfo, sizeof(*DisplayInfo));
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (Adapter->started && Adapter->screens[0].device.active_valid) {
        DisplayInfo->Width = Adapter->screens[0].device.active.width;
        DisplayInfo->Height = Adapter->screens[0].device.active.height;
        DisplayInfo->Pitch = Adapter->screens[0].device.active.width * OD_PRESENT_BYTES_PER_PIXEL;
        DisplayInfo->ColorFormat = D3DDDIFMT_X8R8G8B8;
        DisplayInfo->PhysicAddress = Adapter->screens[0].framebuffer_physical;
        DisplayInfo->TargetId = TargetId;
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    return OdStopDevice(Adapter);
}

NTSTATUS APIENTRY OdRemoveDevice(CONST PVOID MiniportDeviceContext)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    if (Adapter == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    OdStopDevice(Adapter);
    ExFreePoolWithTag(Adapter, OD_POOL_TAG);
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY OdQueryChildRelations(CONST PVOID MiniportDeviceContext,
                                        PDXGK_CHILD_DESCRIPTOR ChildRelations,
                                        ULONG ChildRelationsSize)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    UINT Index;
    SIZE_T Required;
    if (Adapter == NULL || ChildRelations == NULL || Adapter->screen_count == 0) {
        return STATUS_INVALID_PARAMETER;
    }
    Required = (SIZE_T)(Adapter->screen_count + 1u) * sizeof(*ChildRelations);
    if (ChildRelationsSize < Required) {
        return STATUS_BUFFER_TOO_SMALL;
    }
    RtlZeroMemory(ChildRelations, Required);
    for (Index = 0; Index < Adapter->screen_count; ++Index) {
        ChildRelations[Index].ChildDeviceType = TypeVideoOutput;
        ChildRelations[Index].ChildUid = Index;
        ChildRelations[Index].ChildCapabilities.Type.VideoOutput.InterfaceTechnology =
            D3DKMDT_VOT_OTHER;
        ChildRelations[Index].ChildCapabilities.Type.VideoOutput.MonitorOrientationAwareness =
            D3DKMDT_MOA_NONE;
        ChildRelations[Index].ChildCapabilities.Type.VideoOutput.SupportsSdtvModes = FALSE;
        ChildRelations[Index].ChildCapabilities.HpdAwareness = HpdAwarenessAlwaysConnected;
    }
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY OdQueryChildStatus(CONST PVOID MiniportDeviceContext,
                                     PDXGK_CHILD_STATUS ChildStatus,
                                     BOOLEAN NonDestructiveOnly)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    UNREFERENCED_PARAMETER(NonDestructiveOnly);
    if (Adapter == NULL || ChildStatus == NULL ||
        ChildStatus->ChildUid >= Adapter->screen_count) {
        return STATUS_INVALID_PARAMETER;
    }
    if (ChildStatus->Type != StatusConnection) {
        return STATUS_NOT_SUPPORTED;
    }
    ChildStatus->HotPlug.Connected = TRUE;
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY OdQueryDeviceDescriptor(CONST PVOID MiniportDeviceContext,
                                          ULONG ChildUid,
                                          PDXGK_DEVICE_DESCRIPTOR DeviceDescriptor)
{
    if (OdAdapterFromHandle(MiniportDeviceContext) == NULL ||
        ChildUid >= OdAdapterFromHandle(MiniportDeviceContext)->screen_count ||
        DeviceDescriptor == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    return STATUS_GRAPHICS_CHILD_DESCRIPTOR_NOT_SUPPORTED;
}

NTSTATUS APIENTRY OdQueryAdapterInfo(CONST PVOID MiniportDeviceContext,
                                     CONST DXGKARG_QUERYADAPTERINFO *Query)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    DXGK_DRIVERCAPS *Caps;
    if (Adapter == NULL || Query == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    if (Query->Type != DXGKQAITYPE_DRIVERCAPS) {
        return STATUS_NOT_SUPPORTED;
    }
    if (Query->pOutputData == NULL || Query->OutputDataSize < sizeof(DXGK_DRIVERCAPS)) {
        return STATUS_BUFFER_TOO_SMALL;
    }

    Caps = (DXGK_DRIVERCAPS *)Query->pOutputData;
    RtlZeroMemory(Caps, sizeof(*Caps));
    Caps->HighestAcceptableAddress = Adapter->highest_physical_address;
    if (Adapter->screen_count == 1 &&
        (Adapter->screens[0].device.caps & OD_CAP_CURSOR) != 0) {
        Caps->MaxPointerWidth = Adapter->screens[0].device.cursor_max_width;
        Caps->MaxPointerHeight = Adapter->screens[0].device.cursor_max_height;
        Caps->PointerCaps.Color = TRUE;
    }
    Caps->PresentationCaps.NoScreenToScreenBlt = TRUE;
    Caps->SupportNonVGA = TRUE;
    Caps->WDDMVersion = DXGKDDI_WDDMv1_2;
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY OdSetPointerPosition(CONST PVOID MiniportDeviceContext,
                                       CONST DXGKARG_SETPOINTERPOSITION *Position)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    NTSTATUS Status = STATUS_SUCCESS;
    if (Adapter == NULL || Position == NULL || Position->VidPnSourceId != OD_SOURCE_ID ||
        Position->Flags.Reserved != 0) {
        return STATUS_INVALID_PARAMETER;
    }
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (!Adapter->started || Adapter->stopping) {
        Status = STATUS_DEVICE_NOT_READY;
    } else if (Adapter->screen_count != 1 ||
               (Adapter->screens[0].device.caps & OD_CAP_CURSOR) == 0) {
        Status = STATUS_NOT_SUPPORTED;
    } else {
        Adapter->cursor_x = Position->X;
        Adapter->cursor_y = Position->Y;
        Adapter->cursor_requested_visible = Position->Flags.Visible != 0;
        if (Adapter->powered && Adapter->screens[0].visible && Adapter->screens[0].device.cursor_image_valid &&
            !OdCursorPosition(&Adapter->screens[0].device, Position->X, Position->Y,
                              Adapter->cursor_requested_visible)) {
            Status = STATUS_UNSUCCESSFUL;
        } else if (Adapter->powered && Adapter->screens[0].device.cursor_image_valid) {
            Adapter->screens[0].device.cursor_visible =
                Adapter->screens[0].visible && Adapter->cursor_requested_visible;
        }
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    return Status;
}

NTSTATUS APIENTRY OdSetPointerShape(CONST PVOID MiniportDeviceContext,
                                    CONST DXGKARG_SETPOINTERSHAPE *Shape)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    PUCHAR Pixels;
    PUCHAR OldPixels;
    SIZE_T Bytes;
    ULONGLONG RowBytes;
    ULONGLONG LastSourceByte;
    NTSTATUS Status = STATUS_SUCCESS;
    if (Adapter == NULL || Shape == NULL || Shape->VidPnSourceId != OD_SOURCE_ID ||
        Shape->Flags.Value != 2u || Shape->Width == 0 || Shape->Height == 0 ||
        Shape->Width > 64u || Shape->Height > 64u ||
        Shape->pPixels == NULL ||
        Shape->XHot >= Shape->Width || Shape->YHot >= Shape->Height) {
        return STATUS_INVALID_PARAMETER;
    }
    RowBytes = (ULONGLONG)Shape->Width * OD_PRESENT_BYTES_PER_PIXEL;
    LastSourceByte = (ULONGLONG)Shape->Pitch * (Shape->Height - 1u) + RowBytes;
    if (RowBytes > MAXULONG || Shape->Pitch < RowBytes ||
        LastSourceByte > MAXULONG_PTR ||
        (ULONG_PTR)Shape->pPixels > MAXULONG_PTR - (ULONG_PTR)LastSourceByte) {
        return STATUS_INVALID_PARAMETER;
    }
    Bytes = (SIZE_T)RowBytes * Shape->Height;
    Pixels = (PUCHAR)ExAllocatePool2(POOL_FLAG_NON_PAGED, Bytes, OD_POOL_TAG);
    if (Pixels == NULL) {
        return STATUS_NO_MEMORY;
    }
    __try {
        UINT Row;
        for (Row = 0; Row < Shape->Height; ++Row) {
            RtlCopyMemory(Pixels + (SIZE_T)Row * (SIZE_T)RowBytes,
                          (CONST UCHAR *)Shape->pPixels + (SIZE_T)Row * Shape->Pitch,
                          (SIZE_T)RowBytes);
        }
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        ExFreePoolWithTag(Pixels, OD_POOL_TAG);
        return GetExceptionCode();
    }
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (!OdCanAccessDevice(Adapter)) {
        Status = STATUS_DEVICE_NOT_READY;
    } else if (Adapter->screen_count != 1 ||
               (Adapter->screens[0].device.caps & OD_CAP_CURSOR) == 0) {
        Status = STATUS_NOT_SUPPORTED;
    } else if (Shape->Width > Adapter->screens[0].device.cursor_max_width ||
               Shape->Height > Adapter->screens[0].device.cursor_max_height) {
        Status = STATUS_INVALID_PARAMETER;
    } else if (!OdCursorShape(&Adapter->screens[0].device, Pixels, Shape->Width,
                              Shape->Height, (UINT)RowBytes,
                              Shape->XHot, Shape->YHot)) {
        Status = STATUS_UNSUCCESSFUL;
    } else {
        OldPixels = Adapter->cursor_pixels;
        Adapter->cursor_pixels = Pixels;
        Adapter->cursor_bytes = Bytes;
        Adapter->cursor_width = Shape->Width;
        Adapter->cursor_height = Shape->Height;
        Adapter->cursor_pitch = (UINT)RowBytes;
        Adapter->cursor_hot_x = Shape->XHot;
        Adapter->cursor_hot_y = Shape->YHot;
        Pixels = OldPixels;
        if (Adapter->screens[0].visible && Adapter->cursor_requested_visible &&
            !OdCursorPosition(&Adapter->screens[0].device, Adapter->cursor_x,
                              Adapter->cursor_y, TRUE)) {
            Status = STATUS_UNSUCCESSFUL;
        } else {
            Adapter->screens[0].device.cursor_visible =
                Adapter->screens[0].visible && Adapter->cursor_requested_visible;
        }
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    if (Pixels != NULL) {
        ExFreePoolWithTag(Pixels, OD_POOL_TAG);
    }
    return Status;
}

NTSTATUS APIENTRY OdSetVidPnSourceVisibility(CONST PVOID MiniportDeviceContext,
                                             CONST DXGKARG_SETVIDPNSOURCEVISIBILITY *Visibility)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    UINT First;
    UINT End;
    UINT Index;
    NTSTATUS Status = STATUS_SUCCESS;
    if (Adapter == NULL || Visibility == NULL ||
        (Visibility->VidPnSourceId >= RTL_NUMBER_OF(Adapter->screens) &&
         Visibility->VidPnSourceId != DXGK_ALL_VIDPN_SOURCES)) {
        return STATUS_INVALID_PARAMETER;
    }
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (!Adapter->started || Adapter->stopping || !Adapter->powered) {
        Status = STATUS_DEVICE_NOT_READY;
    } else {
        BOOLEAN NewVisible = Visibility->Visible != FALSE;
        First = Visibility->VidPnSourceId == DXGK_ALL_VIDPN_SOURCES ? 0u :
                Visibility->VidPnSourceId;
        End = Visibility->VidPnSourceId == DXGK_ALL_VIDPN_SOURCES ?
              Adapter->screen_count : First + 1u;
        if (End > Adapter->screen_count) {
            Status = STATUS_INVALID_PARAMETER;
        } else {
            for (Index = First; Index < End; ++Index) {
                OD_SCREEN *Screen = &Adapter->screens[Index];
                if (NewVisible && Screen->device.active_valid &&
                    !Screen->device.disabled && Screen->shadow != NULL &&
                    !OdPresent(&Screen->device, Screen->shadow,
                               Screen->shadow_width * OD_PRESENT_BYTES_PER_PIXEL)) {
                    Status = STATUS_UNSUCCESSFUL;
                    break;
                }
                if (!NewVisible && Screen->device.active_valid &&
                    !OdBlank(&Screen->device)) {
                    Status = STATUS_UNSUCCESSFUL;
                    break;
                }
                Screen->visible = NewVisible;
                if (Index == 0 && Screen->device.cursor_visible && !NewVisible) {
                    if (!OdCursorPosition(&Screen->device, Adapter->cursor_x,
                                          Adapter->cursor_y, FALSE)) {
                        Status = STATUS_UNSUCCESSFUL;
                        break;
                    }
                    Screen->device.cursor_visible = FALSE;
                } else if (Index == 0 && NewVisible &&
                           Adapter->cursor_requested_visible &&
                           Screen->device.cursor_image_valid) {
                    if (!OdCursorPosition(&Screen->device, Adapter->cursor_x,
                                          Adapter->cursor_y, TRUE)) {
                        Status = STATUS_UNSUCCESSFUL;
                        break;
                    }
                    Screen->device.cursor_visible = TRUE;
                }
            }
        }
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    return Status;
}

NTSTATUS APIENTRY OdPresentDisplayOnly(CONST PVOID MiniportDeviceContext,
                                       CONST DXGKARG_PRESENT_DISPLAYONLY *Present)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    OD_SCREEN *Screen;
    CONST D3DKMT_MOVE_RECT *Moves;
    CONST RECT *DirtyRects;
    CONST UCHAR *Source;
    LONG SourcePitch;
    ULONG MoveCount;
    ULONG DirtyCount;
    UINT Width;
    UINT Height;
    ULONGLONG RowBytes64;
    ULONGLONG LastByte;
    SIZE_T Bytes;
    ULONG Index;
    UINT Row;
    NTSTATUS Status = STATUS_SUCCESS;

    if (Adapter == NULL || Present == NULL ||
        Present->VidPnSourceId >= RTL_NUMBER_OF(Adapter->screens) ||
        Present->pSource == NULL || Present->BytesPerPixel != OD_PRESENT_BYTES_PER_PIXEL ||
        Present->Pitch <= 0 || Present->Flags.Rotate ||
        (Present->Flags.Value & ~1u) != 0 || Present->NumMoves > OD_RECT_LIMIT ||
        Present->NumDirtyRects > OD_RECT_LIMIT ||
        (Present->NumMoves != 0 && Present->pMoves == NULL) ||
        (Present->NumDirtyRects != 0 && Present->pDirtyRect == NULL)) {
        return STATUS_INVALID_PARAMETER;
    }
    MoveCount = Present->NumMoves;
    DirtyCount = Present->NumDirtyRects;
    Moves = Present->pMoves;
    DirtyRects = Present->pDirtyRect;
    Source = (CONST UCHAR *)Present->pSource;
    SourcePitch = Present->Pitch;
    if ((MoveCount != 0 &&
         (ULONG_PTR)Moves > MAXULONG_PTR - (SIZE_T)MoveCount * sizeof(*Moves)) ||
        (DirtyCount != 0 &&
         (ULONG_PTR)DirtyRects > MAXULONG_PTR - (SIZE_T)DirtyCount * sizeof(*DirtyRects))) {
        return STATUS_INVALID_PARAMETER;
    }

    ExAcquireFastMutex(&Adapter->device_mutex);
    if (!OdCanAccessDevice(Adapter) || Present->VidPnSourceId >= Adapter->screen_count) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_DEVICE_NOT_READY;
    }
    Screen = &Adapter->screens[Present->VidPnSourceId];
    if (!Screen->device.active_valid || Screen->shadow == NULL || Screen->candidate == NULL) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_DEVICE_NOT_READY;
    }
    Width = Screen->device.active.width;
    Height = Screen->device.active.height;
    RowBytes64 = (ULONGLONG)Width * OD_PRESENT_BYTES_PER_PIXEL;
    if (Width == 0 || Height == 0 || RowBytes64 > MAXULONG ||
        (ULONGLONG)SourcePitch < RowBytes64 ||
        (ULONGLONG)SourcePitch * (Height - 1u) > MAXULONG_PTR - RowBytes64) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_INVALID_PARAMETER;
    }
    if (RowBytes64 > OD_FRAMEBUFFER_BYTES / Height) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_INVALID_PARAMETER;
    }
    Bytes = (SIZE_T)RowBytes64 * Height;
    if (Bytes > OD_FRAMEBUFFER_BYTES || Bytes != Screen->shadow_bytes ||
        Width != Screen->shadow_width || Height != Screen->shadow_height) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_DEVICE_CONFIGURATION_ERROR;
    }
    LastByte = (ULONGLONG)SourcePitch * (Height - 1u) + RowBytes64;
    if (LastByte > MAXULONG_PTR ||
        (ULONG_PTR)Source > MAXULONG_PTR - (ULONG_PTR)LastByte) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_INVALID_PARAMETER;
    }

    RtlCopyMemory(Screen->candidate, Screen->shadow, Bytes);
    __try {
        if (MoveCount == 0 && DirtyCount == 0) {
            for (Row = 0; Row < Height; ++Row) {
                RtlCopyMemory(Screen->candidate + (SIZE_T)Row * (SIZE_T)RowBytes64,
                              Source + (SIZE_T)Row * (SIZE_T)SourcePitch,
                              (SIZE_T)RowBytes64);
            }
        } else {
            for (Index = 0; Index < MoveCount; ++Index) {
                D3DKMT_MOVE_RECT Move;
                UINT MoveWidth;
                UINT MoveHeight;
                UINT MoveRow;
                Move = Moves[Index];
                if (!OdValidMove(&Move, Width, Height)) {
                    Status = STATUS_INVALID_PARAMETER;
                    break;
                }
                MoveWidth = (UINT)(Move.DestRect.right - Move.DestRect.left);
                MoveHeight = (UINT)(Move.DestRect.bottom - Move.DestRect.top);
                for (MoveRow = 0; MoveRow < MoveHeight; ++MoveRow) {
                    RtlCopyMemory(
                        Screen->candidate +
                            (SIZE_T)(Move.DestRect.top + (LONG)MoveRow) *
                                (SIZE_T)RowBytes64 +
                            (SIZE_T)Move.DestRect.left * OD_PRESENT_BYTES_PER_PIXEL,
                        Screen->shadow +
                            (SIZE_T)(Move.SourcePoint.y + (LONG)MoveRow) *
                                (SIZE_T)RowBytes64 +
                            (SIZE_T)Move.SourcePoint.x * OD_PRESENT_BYTES_PER_PIXEL,
                        (SIZE_T)MoveWidth * OD_PRESENT_BYTES_PER_PIXEL);
                }
            }
            if (NT_SUCCESS(Status)) {
                for (Index = 0; Index < DirtyCount; ++Index) {
                    RECT Rect;
                    UINT DirtyWidth;
                    UINT DirtyHeight;
                    UINT DirtyRow;
                    Rect = DirtyRects[Index];
                    if (!OdValidDirtyRect(&Rect, Width, Height)) {
                        Status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                    DirtyWidth = (UINT)(Rect.right - Rect.left);
                    DirtyHeight = (UINT)(Rect.bottom - Rect.top);
                    for (DirtyRow = 0; DirtyRow < DirtyHeight; ++DirtyRow) {
                        RtlCopyMemory(
                        Screen->candidate +
                                (SIZE_T)(Rect.top + (LONG)DirtyRow) * (SIZE_T)RowBytes64 +
                                (SIZE_T)Rect.left * OD_PRESENT_BYTES_PER_PIXEL,
                            Source +
                                (SIZE_T)(Rect.top + (LONG)DirtyRow) *
                                    (SIZE_T)SourcePitch +
                                (SIZE_T)Rect.left * OD_PRESENT_BYTES_PER_PIXEL,
                            (SIZE_T)DirtyWidth * OD_PRESENT_BYTES_PER_PIXEL);
                    }
                }
            }
        }
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        Status = GetExceptionCode();
        goto PresentCleanup;
    }
    if (!NT_SUCCESS(Status)) {
        goto PresentCleanup;
    }

    if (Screen->visible && !OdPresent(&Screen->device, Screen->candidate,
                                       (uint32_t)RowBytes64)) {
        Status = STATUS_UNSUCCESSFUL;
        goto PresentCleanup;
    }
    RtlCopyMemory(Screen->shadow, Screen->candidate, Bytes);

PresentCleanup:
    ExReleaseFastMutex(&Adapter->device_mutex);
    return Status;
}

NTSTATUS OdApplyMode(OD_ADAPTER *Adapter, UINT SourceId, UINT Width, UINT Height)
{
    PUCHAR NewShadow;
    PUCHAR NewCandidate;
    OD_SCREEN *Screen;
    ULONGLONG Bytes64;
    SIZE_T Bytes;
    NTSTATUS Status = STATUS_SUCCESS;

    if (Adapter == NULL || SourceId >= RTL_NUMBER_OF(Adapter->screens) ||
        Width == 0 || Height == 0) {
        return STATUS_INVALID_PARAMETER;
    }
    if ((ULONGLONG)Width > OD_FRAMEBUFFER_BYTES /
                               (OD_PRESENT_BYTES_PER_PIXEL * (ULONGLONG)Height)) {
        return STATUS_INVALID_PARAMETER;
    }
    Bytes64 = (ULONGLONG)Width * Height * OD_PRESENT_BYTES_PER_PIXEL;
    Bytes = (SIZE_T)Bytes64;
    NewShadow = (PUCHAR)ExAllocatePool2(POOL_FLAG_NON_PAGED, Bytes, OD_POOL_TAG);
    NewCandidate = (PUCHAR)ExAllocatePool2(POOL_FLAG_NON_PAGED, Bytes, OD_POOL_TAG);
    if (NewShadow == NULL || NewCandidate == NULL) {
        if (NewShadow != NULL) {
            ExFreePoolWithTag(NewShadow, OD_POOL_TAG);
        }
        if (NewCandidate != NULL) {
            ExFreePoolWithTag(NewCandidate, OD_POOL_TAG);
        }
        ExAcquireFastMutex(&Adapter->device_mutex);
        if (OdCanAccessDevice(Adapter) && SourceId < Adapter->screen_count && SourceId == 0 &&
            Adapter->screens[0].device.pending_seq != 0 &&
            Adapter->screens[0].device.pending_mode.width == Width &&
            Adapter->screens[0].device.pending_mode.height == Height) {
            OdCompleteModeRequest(&Adapter->screens[0].device,
                                  Adapter->screens[0].device.pending_seq, 3u);
        }
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_NO_MEMORY;
    }
    RtlZeroMemory(NewShadow, Bytes);
    RtlZeroMemory(NewCandidate, Bytes);
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (!Adapter->started || !Adapter->powered || Adapter->stopping ||
        SourceId >= Adapter->screen_count) {
        Status = STATUS_DEVICE_NOT_READY;
    } else {
        Screen = &Adapter->screens[SourceId];
        if (Width > Screen->device.max_width || Height > Screen->device.max_height) {
            Status = STATUS_NOT_SUPPORTED;
        } else if (!OdSetMode(&Screen->device, Width, Height)) {
            Status = STATUS_NOT_SUPPORTED;
        } else {
            PUCHAR OldShadow = Screen->shadow;
            PUCHAR OldCandidate = Screen->candidate;
            Screen->shadow = NewShadow;
            Screen->candidate = NewCandidate;
            Screen->shadow_bytes = Bytes;
            Screen->shadow_width = Width;
            Screen->shadow_height = Height;
            NewShadow = OldShadow;
            NewCandidate = OldCandidate;
            if (SourceId == 0 && Screen->device.pending_seq != 0 &&
                Screen->device.pending_mode.width == Width &&
                Screen->device.pending_mode.height == Height) {
                OdCompleteModeRequest(&Screen->device, Screen->device.pending_seq, 0u);
            }
        }
        if (Status != STATUS_SUCCESS && SourceId == 0 &&
            Screen->device.pending_seq != 0 &&
            Screen->device.pending_mode.width == Width &&
            Screen->device.pending_mode.height == Height) {
            OdCompleteModeRequest(&Screen->device, Screen->device.pending_seq, 3u);
        }
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    if (NewShadow != NULL) {
        ExFreePoolWithTag(NewShadow, OD_POOL_TAG);
    }
    if (NewCandidate != NULL) {
        ExFreePoolWithTag(NewCandidate, OD_POOL_TAG);
    }
    return Status;
}

NTSTATUS OdDisableSource(OD_ADAPTER *Adapter, UINT SourceId)
{
    NTSTATUS Status = STATUS_SUCCESS;
    if (Adapter == NULL || SourceId >= RTL_NUMBER_OF(Adapter->screens)) {
        return STATUS_INVALID_PARAMETER;
    }
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (!Adapter->started || !Adapter->powered || Adapter->stopping ||
        SourceId >= Adapter->screen_count) {
        Status = STATUS_DEVICE_NOT_READY;
    } else if (SourceId == 0) {
        OD_SCREEN *Screen = &Adapter->screens[0];
        if (Screen->device.cursor_visible &&
            !OdCursorPosition(&Screen->device, Adapter->cursor_x,
                              Adapter->cursor_y, FALSE)) {
            Status = STATUS_UNSUCCESSFUL;
        } else {
            Screen->device.cursor_visible = FALSE;
            if (Screen->device.active_valid && !OdBlank(&Screen->device)) {
                Status = STATUS_UNSUCCESSFUL;
            } else {
                Screen->visible = FALSE;
            }
        }
    } else if (!OdDisableSecondary(&Adapter->screens[1].device)) {
        Status = STATUS_UNSUCCESSFUL;
    } else {
        Adapter->screens[1].visible = FALSE;
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    return Status;
}

static NTSTATUS OdDispatchIoRequest(CONST PVOID MiniportDeviceContext,
                                    ULONG VidPnSourceId,
                                    PVIDEO_REQUEST_PACKET VideoRequestPacket)
{
    UNREFERENCED_PARAMETER(MiniportDeviceContext);
    UNREFERENCED_PARAMETER(VidPnSourceId);
    UNREFERENCED_PARAMETER(VideoRequestPacket);
    return STATUS_NOT_SUPPORTED;
}

NTSTATUS APIENTRY OdEscape(CONST PVOID MiniportDeviceContext,
                           CONST DXGKARG_ESCAPE *Escape)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    OD_RESIZE_ESCAPE Request;
    NTSTATUS Status = STATUS_SUCCESS;

    if (Adapter == NULL || Escape == NULL || Escape->hDevice != NULL ||
        Escape->hContext != NULL || Escape->Flags.Value != 0 ||
        Escape->pPrivateDriverData == NULL ||
        Escape->PrivateDriverDataSize != sizeof(Request)) {
        return STATUS_INVALID_PARAMETER;
    }
    __try {
        RtlCopyMemory(&Request, Escape->pPrivateDriverData, sizeof(Request));
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return GetExceptionCode();
    }
    if (Request.magic != OD_RESIZE_MAGIC || Request.size != sizeof(Request) ||
        Request.version != OD_RESIZE_VERSION || Request.reserved != 0) {
        return STATUS_INVALID_PARAMETER;
    }

    ExAcquireFastMutex(&Adapter->device_mutex);
    if (!Adapter->started || !Adapter->powered || Adapter->stopping ||
        Adapter->screen_count == 0) {
        Status = STATUS_DEVICE_NOT_READY;
    } else if (Request.operation == OD_RESIZE_QUERY) {
        if (Request.result != 0 || Request.sequence != 0 ||
            Request.width != 0 || Request.height != 0) {
            Status = STATUS_INVALID_PARAMETER;
        } else if (Adapter->screens[0].device.pending_seq != 0) {
            Request.result = OD_RESIZE_RESULT_PENDING;
            Request.sequence = Adapter->screens[0].device.pending_seq;
            Request.width = Adapter->screens[0].device.pending_mode.width;
            Request.height = Adapter->screens[0].device.pending_mode.height;
        } else {
            Request.result = OD_RESIZE_RESULT_NONE;
        }
    } else if (Request.operation == OD_RESIZE_DECLINE ||
               Request.operation == OD_RESIZE_FAIL ||
               Request.operation == OD_RESIZE_UNSUPPORTED) {
        uint32_t Reason = Request.operation == OD_RESIZE_DECLINE ? 2u :
                          (Request.operation == OD_RESIZE_FAIL ? 3u : 1u);
        if (Request.result != 0 || Request.sequence == 0 ||
            Request.width != 0 || Request.height != 0) {
            Status = STATUS_INVALID_PARAMETER;
        } else if (Request.sequence != Adapter->screens[0].device.pending_seq) {
            Request.result = OD_RESIZE_RESULT_STALE;
        } else {
            int Completion = OdCompleteModeRequest(&Adapter->screens[0].device,
                                                   Request.sequence, Reason);
            if (Completion == OD_MODE_REQUEST_STALE) {
                Request.result = OD_RESIZE_RESULT_STALE;
            } else if (Completion == OD_MODE_REQUEST_COMPLETED) {
                Request.result = OD_RESIZE_RESULT_ACCEPTED;
            } else {
                Status = STATUS_UNSUCCESSFUL;
            }
        }
    } else {
        Status = STATUS_INVALID_PARAMETER;
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    if (!NT_SUCCESS(Status)) {
        return Status;
    }
    __try {
        RtlCopyMemory(Escape->pPrivateDriverData, &Request, sizeof(Request));
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return GetExceptionCode();
    }
    return STATUS_SUCCESS;
}

static NTSTATUS OdSetPowerState(CONST PVOID MiniportDeviceContext, ULONG DeviceUid,
                                DEVICE_POWER_STATE DevicePowerState, POWER_ACTION ActionType)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    NTSTATUS Status = STATUS_SUCCESS;
    BOOLEAN AdapterPowerRequest;
    UNREFERENCED_PARAMETER(ActionType);
    if (Adapter == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    AdapterPowerRequest = DeviceUid == DISPLAY_ADAPTER_HW_ID;
    if (!AdapterPowerRequest) {
        if (DeviceUid >= Adapter->screen_count) {
            return STATUS_INVALID_PARAMETER;
        }
        // Child power state does not gate the adapter or its virtual scanout.
        return STATUS_SUCCESS;
    }
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (DevicePowerState == PowerDeviceD0) {
        Adapter->powered = TRUE;
        if (Adapter->started && !Adapter->stopping) {
            if (!OdPoll(&Adapter->screens[0].device) || !OdRestoreCachedStateLocked(Adapter)) {
                Status = STATUS_UNSUCCESSFUL;
            }
        }
        ExReleaseFastMutex(&Adapter->device_mutex);
        return Status;
    }
    if (DevicePowerState == PowerDeviceD1 || DevicePowerState == PowerDeviceD2 ||
        DevicePowerState == PowerDeviceD3) {
        if (Adapter->started && Adapter->powered) {
            UINT Index;
            if (Adapter->screens[0].device.cursor_visible) {
                if (!OdCursorPosition(&Adapter->screens[0].device, Adapter->cursor_x,
                                      Adapter->cursor_y, FALSE)) {
                    Status = STATUS_UNSUCCESSFUL;
                } else {
                    Adapter->screens[0].device.cursor_visible = FALSE;
                }
            }
            for (Index = 0; Index < Adapter->screen_count; ++Index) {
                if (Adapter->screens[Index].device.active_valid &&
                    !OdBlank(&Adapter->screens[Index].device)) {
                    Status = STATUS_UNSUCCESSFUL;
                }
            }
        }
        Adapter->powered = FALSE;
        ExReleaseFastMutex(&Adapter->device_mutex);
        return Status;
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    return STATUS_INVALID_PARAMETER;
}

// These callbacks run during a system bugcheck at any IRQL. Keep them and all
// accessed state nonpageable, avoid locks and kernel services, and write only
// to the already mapped single primary framebuffer.
static NTSTATUS APIENTRY OdSystemDisplayEnable(
    PVOID MiniportDeviceContext, D3DDDI_VIDEO_PRESENT_TARGET_ID TargetId,
    PDXGKARG_SYSTEM_DISPLAY_ENABLE_FLAGS Flags, UINT *Width, UINT *Height,
    D3DDDIFORMAT *ColorFormat)
{
    OD_ADAPTER *Adapter = (OD_ADAPTER *)MiniportDeviceContext;
    UINT ModeWidth;
    UINT ModeHeight;
    UINT ModeStride;
    ULONG DeviceStatus;
    ULONG DeviceFormat;

    UNREFERENCED_PARAMETER(Flags);
    if (Adapter == NULL || Width == NULL || Height == NULL || ColorFormat == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
    InterlockedExchange(&Adapter->system_display_enabled, 0);
    if ((TargetId != OD_CHILD_UID && TargetId != OD_TARGET_UNINITIALIZED) ||
        Adapter->screen_count != 1 ||
        !Adapter->started || Adapter->stopping || !Adapter->powered ||
        Adapter->screens[0].framebuffer == NULL || Adapter->registers == NULL) {
        return STATUS_NOT_SUPPORTED;
    }
    DeviceStatus = READ_REGISTER_ULONG(
        (volatile ULONG *)(Adapter->registers + OD_STATUS));
    ModeWidth = READ_REGISTER_ULONG(
        (volatile ULONG *)(Adapter->registers + OD_ACTIVE_WIDTH));
    ModeHeight = READ_REGISTER_ULONG(
        (volatile ULONG *)(Adapter->registers + OD_ACTIVE_HEIGHT));
    DeviceFormat = READ_REGISTER_ULONG(
        (volatile ULONG *)(Adapter->registers + OD_ACTIVE_FORMAT));
    ModeStride = READ_REGISTER_ULONG(
        (volatile ULONG *)(Adapter->registers + OD_STRIDE));
    if ((DeviceStatus & 1u) == 0u || DeviceFormat != OD_FORMAT_BGRX8888 ||
        ModeWidth < 640u || ModeWidth > 4096u ||
        ModeHeight < 480u || ModeHeight > 2304u ||
        ModeStride != ModeWidth * OD_PRESENT_BYTES_PER_PIXEL ||
        (ULONGLONG)ModeStride * ModeHeight > OD_FRAMEBUFFER_BYTES) {
        return STATUS_NOT_SUPPORTED;
    }

    Adapter->system_display_width = ModeWidth;
    Adapter->system_display_height = ModeHeight;
    Adapter->system_display_stride = ModeStride;
    *Width = ModeWidth;
    *Height = ModeHeight;
    *ColorFormat = D3DDDIFMT_X8R8G8B8;
    InterlockedExchange(&Adapter->system_display_enabled, 1);
    return STATUS_SUCCESS;
}

static VOID APIENTRY OdSystemDisplayWrite(
    PVOID MiniportDeviceContext, PVOID Source, UINT SourceWidth,
    UINT SourceHeight, UINT SourceStride, UINT PositionX, UINT PositionY)
{
    OD_ADAPTER *Adapter = (OD_ADAPTER *)MiniportDeviceContext;
    CONST UCHAR *SourceBytes = (CONST UCHAR *)Source;
    UINT ModeWidth;
    UINT ModeHeight;
    ULONGLONG SourceRowBytes;
    ULONGLONG SourceSpan;
    ULONGLONG LastDestinationByte;
    UINT Row;

    if (Adapter == NULL || Source == NULL || SourceWidth == 0 || SourceHeight == 0 ||
        InterlockedCompareExchange(&Adapter->system_display_enabled, 0, 0) == 0 ||
        Adapter->screen_count != 1 || !Adapter->started || Adapter->stopping ||
        !Adapter->powered || Adapter->screens[0].framebuffer == NULL ||
        Adapter->registers == NULL) {
        return;
    }
    ModeWidth = Adapter->system_display_width;
    ModeHeight = Adapter->system_display_height;
    if (PositionX > ModeWidth || SourceWidth > ModeWidth - PositionX ||
        PositionY > ModeHeight || SourceHeight > ModeHeight - PositionY) {
        return;
    }
    SourceRowBytes = (ULONGLONG)SourceWidth * OD_PRESENT_BYTES_PER_PIXEL;
    if (SourceRowBytes > SourceStride ||
        SourceStride > MAXULONG_PTR / SourceHeight ||
        Adapter->system_display_stride != ModeWidth * OD_PRESENT_BYTES_PER_PIXEL ||
        (ULONGLONG)Adapter->system_display_stride * ModeHeight > OD_FRAMEBUFFER_BYTES) {
        return;
    }
    SourceSpan = (ULONGLONG)(SourceHeight - 1u) * SourceStride + SourceRowBytes;
    if (SourceSpan > MAXULONG_PTR - (ULONG_PTR)Source) {
        return;
    }
    LastDestinationByte =
        ((ULONGLONG)(PositionY + SourceHeight - 1u) * ModeWidth +
         PositionX + SourceWidth) * OD_PRESENT_BYTES_PER_PIXEL;
    if (LastDestinationByte > OD_FRAMEBUFFER_BYTES) {
        return;
    }

    for (Row = 0; Row < SourceHeight; ++Row) {
        CONST UCHAR *SourceRow = SourceBytes + (SIZE_T)Row * SourceStride;
        volatile uint32_t *DestinationRow = Adapter->screens[0].framebuffer +
            (SIZE_T)(PositionY + Row) * (Adapter->system_display_stride /
                                         OD_PRESENT_BYTES_PER_PIXEL) + PositionX;
        UINT Column;

        for (Column = 0; Column < SourceWidth; ++Column) {
            UINT Offset = Column * OD_PRESENT_BYTES_PER_PIXEL;
            uint32_t Pixel = (uint32_t)SourceRow[Offset] |
                             ((uint32_t)SourceRow[Offset + 1u] << 8) |
                             ((uint32_t)SourceRow[Offset + 2u] << 16);
            DestinationRow[Column] = Pixel;
        }
    }
    KeMemoryBarrier();
    WRITE_REGISTER_ULONG((volatile ULONG *)(Adapter->registers + OD_FRAME_GENERATION), 0u);
}

NTSTATUS DriverEntry(PDRIVER_OBJECT DriverObject, PUNICODE_STRING RegistryPath)
{
    KMDDOD_INITIALIZATION_DATA InitializationData;
    RtlZeroMemory(&InitializationData, sizeof(InitializationData));
    InitializationData.Version = DXGKDDI_INTERFACE_VERSION_WIN8;
    InitializationData.DxgkDdiAddDevice = OdAddDevice;
    InitializationData.DxgkDdiStartDevice = OdStartDevice;
    InitializationData.DxgkDdiStopDevice = OdStopDevice;
    InitializationData.DxgkDdiStopDeviceAndReleasePostDisplayOwnership =
        OdStopDeviceAndReleasePostDisplayOwnership;
    InitializationData.DxgkDdiRemoveDevice = OdRemoveDevice;
    InitializationData.DxgkDdiDispatchIoRequest = OdDispatchIoRequest;
    InitializationData.DxgkDdiEscape = OdEscape;
    InitializationData.DxgkDdiQueryChildRelations = OdQueryChildRelations;
    InitializationData.DxgkDdiQueryChildStatus = OdQueryChildStatus;
    InitializationData.DxgkDdiQueryDeviceDescriptor = OdQueryDeviceDescriptor;
    InitializationData.DxgkDdiSetPowerState = OdSetPowerState;
    InitializationData.DxgkDdiQueryAdapterInfo = OdQueryAdapterInfo;
    InitializationData.DxgkDdiSetPointerPosition = OdSetPointerPosition;
    InitializationData.DxgkDdiSetPointerShape = OdSetPointerShape;
    InitializationData.DxgkDdiIsSupportedVidPn = OdIsSupportedVidPn;
    InitializationData.DxgkDdiRecommendFunctionalVidPn = OdRecommendFunctionalVidPn;
    InitializationData.DxgkDdiEnumVidPnCofuncModality = OdEnumVidPnCofuncModality;
    InitializationData.DxgkDdiSetVidPnSourceVisibility = OdSetVidPnSourceVisibility;
    InitializationData.DxgkDdiCommitVidPn = OdCommitVidPn;
    InitializationData.DxgkDdiUpdateActiveVidPnPresentPath = OdUpdateActiveVidPnPresentPath;
    InitializationData.DxgkDdiRecommendMonitorModes = OdRecommendMonitorModes;
    InitializationData.DxgkDdiQueryVidPnHWCapability = OdQueryVidPnHardwareCapability;
    InitializationData.DxgkDdiPresentDisplayOnly = OdPresentDisplayOnly;
    InitializationData.DxgkDdiSystemDisplayEnable = OdSystemDisplayEnable;
    InitializationData.DxgkDdiSystemDisplayWrite = OdSystemDisplayWrite;
    return DxgkInitializeDisplayOnlyDriver(DriverObject, RegistryPath, &InitializationData);
}
