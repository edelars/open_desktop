#include <ntifs.h>
#include "miniport.h"

#define OD_RECT_LIMIT 4096u
#define OD_PRESENT_BYTES_PER_PIXEL 4u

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
    BOOLEAN CursorVisible;

    if (!OdCanAccessDevice(Adapter)) {
        return FALSE;
    }
    if (!Adapter->device.active_valid) {
        return Adapter->shadow == NULL;
    }
    if (Adapter->visible) {
        if (Adapter->shadow != NULL &&
            !OdPresent(&Adapter->device, Adapter->shadow,
                       Adapter->shadow_width * OD_PRESENT_BYTES_PER_PIXEL)) {
            return FALSE;
        }
    } else if (!OdBlank(&Adapter->device)) {
        return FALSE;
    }
    if (Adapter->cursor_pixels != NULL) {
        if (!OdCursorShape(&Adapter->device, Adapter->cursor_pixels,
                           Adapter->cursor_width, Adapter->cursor_height,
                           Adapter->cursor_pitch, Adapter->cursor_hot_x,
                           Adapter->cursor_hot_y)) {
            return FALSE;
        }
        CursorVisible = Adapter->visible && Adapter->cursor_requested_visible;
        if (!OdCursorPosition(&Adapter->device, Adapter->cursor_x,
                              Adapter->cursor_y, CursorVisible)) {
            return FALSE;
        }
        Adapter->device.cursor_visible = CursorVisible;
    }
    Adapter->device.reset_pending = 0;
    return TRUE;
}

static BOOLEAN OdFindBars(PCM_RESOURCE_LIST Resources,
                          PHYSICAL_ADDRESS *Bar0, PHYSICAL_ADDRESS *Bar1)
{
    BOOLEAN FoundBar0 = FALSE;
    BOOLEAN FoundBar1 = FALSE;
    PCM_FULL_RESOURCE_DESCRIPTOR Full;
    ULONG DescriptorIndex;
    ULONGLONG Bar0End;
    ULONGLONG Bar1End;

    if (Resources == NULL || Resources->Count != 1 || Bar0 == NULL || Bar1 == NULL) {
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
            if (FoundBar1) {
                return FALSE;
            }
            *Bar1 = Descriptor->u.Memory.Start;
            FoundBar1 = TRUE;
        }
    }
    if (!FoundBar0 || !FoundBar1 || Bar0->QuadPart < 0 || Bar1->QuadPart < 0 ||
        (ULONGLONG)Bar0->QuadPart > MAXULONGLONG - OD_BAR0_BYTES ||
        (ULONGLONG)Bar1->QuadPart > MAXULONGLONG - OD_BAR1_APERTURE_BYTES) {
        return FALSE;
    }
    Bar0End = (ULONGLONG)Bar0->QuadPart + OD_BAR0_BYTES;
    Bar1End = (ULONGLONG)Bar1->QuadPart + OD_BAR1_APERTURE_BYTES;
    return Bar0End <= (ULONGLONG)Bar1->QuadPart ||
           Bar1End <= (ULONGLONG)Bar0->QuadPart;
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
            if (OdPoll(&Adapter->device) && Adapter->device.reset_pending) {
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
    if (Adapter->device.started) {
        if (Adapter->powered) {
            OdStop(&Adapter->device);
        } else {
            Adapter->device.started = 0;
            Adapter->device.active_valid = 0;
            Adapter->device.cursor_visible = 0;
        }
    }
    Adapter->started = FALSE;
    if (Adapter->shadow != NULL) {
        ExFreePoolWithTag(Adapter->shadow, OD_POOL_TAG);
        Adapter->shadow = NULL;
        Adapter->shadow_bytes = 0;
        Adapter->shadow_width = 0;
        Adapter->shadow_height = 0;
    }
    if (Adapter->candidate != NULL) {
        ExFreePoolWithTag(Adapter->candidate, OD_POOL_TAG);
        Adapter->candidate = NULL;
    }
    if (Adapter->cursor_pixels != NULL) {
        ExFreePoolWithTag(Adapter->cursor_pixels, OD_POOL_TAG);
        Adapter->cursor_pixels = NULL;
        Adapter->cursor_bytes = 0;
        Adapter->cursor_width = 0;
        Adapter->cursor_height = 0;
        Adapter->cursor_pitch = 0;
    }
    if (Adapter->framebuffer_mapping != NULL) {
        MmUnmapIoSpace(Adapter->framebuffer_mapping, OD_FRAMEBUFFER_BYTES);
        Adapter->framebuffer_mapping = NULL;
        Adapter->framebuffer = NULL;
    }
    if (Adapter->registers != NULL) {
        MmUnmapIoSpace(Adapter->registers, OD_BAR0_BYTES);
        Adapter->registers = NULL;
    }
    Adapter->framebuffer_bytes = 0;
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
    PHYSICAL_ADDRESS Bar1 = { 0 };
    OD_IO Io;
    NTSTATUS Status;

    UNREFERENCED_PARAMETER(DxgkStartInfo);
    if (Adapter == NULL || DxgkInterface == NULL ||
        NumberOfVideoPresentSources == NULL || NumberOfChildren == NULL ||
        DxgkInterface->DxgkCbGetDeviceInformation == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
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
    if (!OdFindBars(DeviceInfo.TranslatedResourceList, &Bar0, &Bar1)) {
        return STATUS_DEVICE_CONFIGURATION_ERROR;
    }

    Adapter->registers_physical = Bar0;
    Adapter->framebuffer_physical = Bar1;
    Adapter->highest_physical_address = DeviceInfo.HighestPhysicalAddress;
    Adapter->registers = (PUCHAR)MmMapIoSpaceEx(Bar0, OD_BAR0_BYTES, PAGE_READWRITE | PAGE_NOCACHE);
    if (Adapter->registers == NULL) {
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    Adapter->framebuffer_mapping = MmMapIoSpaceEx(
        Bar1, OD_FRAMEBUFFER_BYTES, PAGE_READWRITE | PAGE_NOCACHE);
    if (Adapter->framebuffer_mapping == NULL) {
        OdReleaseDeviceResources(Adapter);
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    Adapter->framebuffer = (volatile uint32_t *)Adapter->framebuffer_mapping;
    Adapter->framebuffer_bytes = OD_FRAMEBUFFER_BYTES;

    RtlZeroMemory(&Io, sizeof(Io));
    Io.context = Adapter;
    Io.read = OdIoRead;
    Io.write = OdIoWrite;
    Io.barrier = OdIoBarrier;
    Io.frame = Adapter->framebuffer;
    Io.physical = (uint64_t)Bar1.QuadPart;
    Io.size = OD_FRAMEBUFFER_BYTES;

    RtlZeroMemory(&Adapter->device, sizeof(Adapter->device));
    if (!OdStart(&Adapter->device, &Io)) {
        OdReleaseDeviceResources(Adapter);
        return STATUS_DEVICE_CONFIGURATION_ERROR;
    }

    ExAcquireFastMutex(&Adapter->device_mutex);
    if (Adapter->started) {
        OdReleaseDeviceResources(Adapter);
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_DEVICE_BUSY;
    }
    Adapter->dxgk = *DxgkInterface;
    Adapter->visible = FALSE;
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
    *NumberOfVideoPresentSources = 1;
    *NumberOfChildren = 1;
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY OdStopDevice(CONST PVOID MiniportDeviceContext)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    if (Adapter == NULL) {
        return STATUS_INVALID_PARAMETER;
    }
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
    if (Adapter->started && Adapter->device.active_valid) {
        DisplayInfo->Width = Adapter->device.active.width;
        DisplayInfo->Height = Adapter->device.active.height;
        DisplayInfo->Pitch = Adapter->device.active.width * OD_PRESENT_BYTES_PER_PIXEL;
        DisplayInfo->ColorFormat = D3DDDIFMT_X8R8G8B8;
        DisplayInfo->PhysicAddress = Adapter->framebuffer_physical;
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
    if (Adapter == NULL || ChildRelations == NULL ||
        ChildRelationsSize < 2 * sizeof(*ChildRelations)) {
        return STATUS_BUFFER_TOO_SMALL;
    }
    RtlZeroMemory(ChildRelations, 2 * sizeof(*ChildRelations));
    ChildRelations->ChildDeviceType = TypeVideoOutput;
    ChildRelations->ChildUid = OD_CHILD_UID;
    ChildRelations->ChildCapabilities.Type.VideoOutput.InterfaceTechnology =
        D3DKMDT_VOT_OTHER;
    ChildRelations->ChildCapabilities.Type.VideoOutput.MonitorOrientationAwareness =
        D3DKMDT_MOA_NONE;
    ChildRelations->ChildCapabilities.Type.VideoOutput.SupportsSdtvModes = FALSE;
    ChildRelations->ChildCapabilities.HpdAwareness = HpdAwarenessAlwaysConnected;
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY OdQueryChildStatus(CONST PVOID MiniportDeviceContext,
                                     PDXGK_CHILD_STATUS ChildStatus,
                                     BOOLEAN NonDestructiveOnly)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    UNREFERENCED_PARAMETER(NonDestructiveOnly);
    if (Adapter == NULL || ChildStatus == NULL || ChildStatus->ChildUid != OD_CHILD_UID) {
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
        ChildUid != OD_CHILD_UID || DeviceDescriptor == NULL) {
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
    Caps->MaxPointerWidth = Adapter->device.cursor_max_width;
    Caps->MaxPointerHeight = Adapter->device.cursor_max_height;
    Caps->PointerCaps.Color = TRUE;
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
    } else {
        Adapter->cursor_x = Position->X;
        Adapter->cursor_y = Position->Y;
        Adapter->cursor_requested_visible = Position->Flags.Visible != 0;
        if (Adapter->powered && Adapter->visible && Adapter->device.cursor_image_valid &&
            !OdCursorPosition(&Adapter->device, Position->X, Position->Y,
                              Adapter->cursor_requested_visible)) {
            Status = STATUS_UNSUCCESSFUL;
        } else if (Adapter->powered && Adapter->device.cursor_image_valid) {
            Adapter->device.cursor_visible =
                Adapter->visible && Adapter->cursor_requested_visible;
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
        Shape->Width > Adapter->device.cursor_max_width ||
        Shape->Height > Adapter->device.cursor_max_height || Shape->pPixels == NULL ||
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
    } else if (!OdCursorShape(&Adapter->device, Pixels, Shape->Width,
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
        if (Adapter->visible && Adapter->cursor_requested_visible &&
            !OdCursorPosition(&Adapter->device, Adapter->cursor_x,
                              Adapter->cursor_y, TRUE)) {
            Status = STATUS_UNSUCCESSFUL;
        } else {
            Adapter->device.cursor_visible =
                Adapter->visible && Adapter->cursor_requested_visible;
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
    NTSTATUS Status = STATUS_SUCCESS;
    if (Adapter == NULL || Visibility == NULL ||
        (Visibility->VidPnSourceId != OD_SOURCE_ID &&
         Visibility->VidPnSourceId != DXGK_ALL_VIDPN_SOURCES)) {
        return STATUS_INVALID_PARAMETER;
    }
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (!Adapter->started || Adapter->stopping) {
        Status = STATUS_DEVICE_NOT_READY;
    } else {
        BOOLEAN NewVisible = Visibility->Visible != FALSE;
        if (Adapter->powered && NewVisible && Adapter->shadow != NULL &&
            !OdPresent(&Adapter->device, Adapter->shadow,
                       Adapter->shadow_width * OD_PRESENT_BYTES_PER_PIXEL)) {
            Status = STATUS_UNSUCCESSFUL;
        } else if (Adapter->powered && !NewVisible && Adapter->device.active_valid &&
                   !OdBlank(&Adapter->device)) {
            Status = STATUS_UNSUCCESSFUL;
        } else {
            Adapter->visible = NewVisible;
            if (Adapter->powered && Adapter->device.cursor_visible && !NewVisible) {
                if (!OdCursorPosition(&Adapter->device, Adapter->cursor_x,
                                      Adapter->cursor_y, FALSE)) {
                    Status = STATUS_UNSUCCESSFUL;
                } else {
                    Adapter->device.cursor_visible = FALSE;
                }
            } else if (Adapter->powered && NewVisible &&
                       Adapter->cursor_requested_visible &&
                       Adapter->device.cursor_image_valid) {
                if (!OdCursorPosition(&Adapter->device, Adapter->cursor_x,
                                      Adapter->cursor_y, TRUE)) {
                    Status = STATUS_UNSUCCESSFUL;
                } else {
                    Adapter->device.cursor_visible = TRUE;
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

    if (Adapter == NULL || Present == NULL || Present->VidPnSourceId != OD_SOURCE_ID ||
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
    if (!OdCanAccessDevice(Adapter) || !Adapter->device.active_valid ||
        Adapter->shadow == NULL) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_DEVICE_NOT_READY;
    }
    Width = Adapter->device.active.width;
    Height = Adapter->device.active.height;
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
    if (Bytes > OD_FRAMEBUFFER_BYTES || Bytes != Adapter->shadow_bytes ||
        Width != Adapter->shadow_width || Height != Adapter->shadow_height) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_DEVICE_CONFIGURATION_ERROR;
    }
    LastByte = (ULONGLONG)SourcePitch * (Height - 1u) + RowBytes64;
    if (LastByte > MAXULONG_PTR ||
        (ULONG_PTR)Source > MAXULONG_PTR - (ULONG_PTR)LastByte) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_INVALID_PARAMETER;
    }

    RtlCopyMemory(Adapter->candidate, Adapter->shadow, Bytes);
    __try {
        if (MoveCount == 0 && DirtyCount == 0) {
            for (Row = 0; Row < Height; ++Row) {
                RtlCopyMemory(Adapter->candidate + (SIZE_T)Row * (SIZE_T)RowBytes64,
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
                        Adapter->candidate +
                            (SIZE_T)(Move.DestRect.top + (LONG)MoveRow) *
                                (SIZE_T)RowBytes64 +
                            (SIZE_T)Move.DestRect.left * OD_PRESENT_BYTES_PER_PIXEL,
                        Adapter->shadow +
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
                            Adapter->candidate +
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

    if (Adapter->visible && !OdPresent(&Adapter->device, Adapter->candidate,
                                       (uint32_t)RowBytes64)) {
        Status = STATUS_UNSUCCESSFUL;
        goto PresentCleanup;
    }
    RtlCopyMemory(Adapter->shadow, Adapter->candidate, Bytes);

PresentCleanup:
    ExReleaseFastMutex(&Adapter->device_mutex);
    return Status;
}

NTSTATUS OdApplyMode(OD_ADAPTER *Adapter, UINT Width, UINT Height)
{
    PUCHAR NewShadow;
    PUCHAR NewCandidate;
    ULONGLONG Bytes64;
    SIZE_T Bytes;
    NTSTATUS Status = STATUS_SUCCESS;

    if (Adapter == NULL || Width == 0 || Height == 0 ||
        Width > 4096u || Height > 2304u) {
        return STATUS_INVALID_PARAMETER;
    }
    if ((ULONGLONG)Width > OD_FRAMEBUFFER_BYTES /
                               (OD_PRESENT_BYTES_PER_PIXEL * (ULONGLONG)Height)) {
        return STATUS_INVALID_PARAMETER;
    }
    Bytes64 = (ULONGLONG)Width * Height * OD_PRESENT_BYTES_PER_PIXEL;
    Bytes = (SIZE_T)Bytes64;
    NewShadow = (PUCHAR)ExAllocatePool2(POOL_FLAG_NON_PAGED, Bytes, OD_POOL_TAG);
    if (NewShadow == NULL) {
        return STATUS_NO_MEMORY;
    }
    NewCandidate = (PUCHAR)ExAllocatePool2(POOL_FLAG_NON_PAGED, Bytes, OD_POOL_TAG);
    if (NewCandidate == NULL) {
        ExFreePoolWithTag(NewShadow, OD_POOL_TAG);
        return STATUS_NO_MEMORY;
    }
    RtlZeroMemory(NewShadow, Bytes);
    RtlZeroMemory(NewCandidate, Bytes);
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (!OdCanAccessDevice(Adapter)) {
        Status = STATUS_DEVICE_NOT_READY;
    } else if (!OdSetMode(&Adapter->device, Width, Height)) {
        Status = STATUS_NOT_SUPPORTED;
    } else {
        PUCHAR OldShadow = Adapter->shadow;
        PUCHAR OldCandidate = Adapter->candidate;
        Adapter->shadow = NewShadow;
        Adapter->candidate = NewCandidate;
        Adapter->shadow_bytes = Bytes;
        Adapter->shadow_width = Width;
        Adapter->shadow_height = Height;
        NewShadow = OldShadow;
        NewCandidate = OldCandidate;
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

static NTSTATUS OdDispatchIoRequest(CONST PVOID MiniportDeviceContext,
                                    ULONG VidPnSourceId,
                                    PVIDEO_REQUEST_PACKET VideoRequestPacket)
{
    UNREFERENCED_PARAMETER(MiniportDeviceContext);
    UNREFERENCED_PARAMETER(VidPnSourceId);
    UNREFERENCED_PARAMETER(VideoRequestPacket);
    return STATUS_NOT_SUPPORTED;
}

static NTSTATUS OdSetPowerState(CONST PVOID MiniportDeviceContext, ULONG DeviceUid,
                                DEVICE_POWER_STATE DevicePowerState, POWER_ACTION ActionType)
{
    OD_ADAPTER *Adapter = OdAdapterFromHandle(MiniportDeviceContext);
    NTSTATUS Status = STATUS_SUCCESS;
    UNREFERENCED_PARAMETER(ActionType);
    if (Adapter == NULL || DeviceUid != DISPLAY_ADAPTER_HW_ID) {
        return STATUS_INVALID_PARAMETER;
    }
    ExAcquireFastMutex(&Adapter->device_mutex);
    if (DevicePowerState == PowerDeviceD0) {
        Adapter->powered = TRUE;
        if (Adapter->started && !Adapter->stopping) {
            if (!OdPoll(&Adapter->device) || !OdRestoreCachedStateLocked(Adapter)) {
                Status = STATUS_UNSUCCESSFUL;
            }
        }
        ExReleaseFastMutex(&Adapter->device_mutex);
        return Status;
    }
    if (DevicePowerState == PowerDeviceD1 || DevicePowerState == PowerDeviceD2 ||
        DevicePowerState == PowerDeviceD3) {
        if (Adapter->started && Adapter->powered) {
            if (Adapter->device.cursor_visible) {
                if (!OdCursorPosition(&Adapter->device, Adapter->cursor_x,
                                      Adapter->cursor_y, FALSE)) {
                    Status = STATUS_UNSUCCESSFUL;
                } else {
                    Adapter->device.cursor_visible = FALSE;
                }
            }
            if (Adapter->device.active_valid && !OdBlank(&Adapter->device)) {
                Status = STATUS_UNSUCCESSFUL;
            }
        }
        Adapter->powered = FALSE;
        ExReleaseFastMutex(&Adapter->device_mutex);
        return Status;
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    return STATUS_INVALID_PARAMETER;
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
    return DxgkInitializeDisplayOnlyDriver(DriverObject, RegistryPath, &InitializationData);
}
