#include "miniport.h"

#define OD_VIDPN_INTERFACE_VERSION DXGK_VIDPN_INTERFACE_VERSION_V1
#define OD_MONITOR_INTERFACE_VERSION DXGK_MONITOR_INTERFACE_VERSION_V1

#define OD_SCREEN_LIMIT 2u
#define OD_MODE_SNAPSHOT_LIMIT (OD_MODE_LIMIT + 2u)

typedef struct _OD_MODE_SNAPSHOT {
    OD_MODE modes[OD_MODE_SNAPSHOT_LIMIT];
    UINT count;
    BOOLEAN activeValid;
    BOOLEAN pendingValid;
    OD_MODE active;
    OD_MODE pending;
} OD_MODE_SNAPSHOT;

static BOOLEAN
OdModeSnapshotContains(const OD_MODE_SNAPSHOT *Snapshot, UINT Width, UINT Height)
{
    UINT i;
    for (i = 0; i < Snapshot->count; ++i) {
        if (Snapshot->modes[i].width == Width &&
            Snapshot->modes[i].height == Height) return TRUE;
    }
    return FALSE;
}

static VOID
OdModeSnapshotAdd(OD_MODE_SNAPSHOT *Snapshot, OD_MODE Mode)
{
    if (Snapshot->count < OD_MODE_SNAPSHOT_LIMIT &&
        !OdModeSnapshotContains(Snapshot, Mode.width, Mode.height)) {
        Snapshot->modes[Snapshot->count++] = Mode;
    }
}

static NTSTATUS
OdTakeModeSnapshot(OD_ADAPTER *Adapter, UINT SourceId, OD_MODE_SNAPSHOT *Snapshot)
{
    OD_DEVICE *device;
    UINT i;

    if (Adapter == NULL || Snapshot == NULL || SourceId >= Adapter->screen_count ||
        SourceId >= OD_SCREEN_LIMIT) return STATUS_INVALID_PARAMETER;

    RtlZeroMemory(Snapshot, sizeof(*Snapshot));
    ExAcquireFastMutex(&Adapter->device_mutex);
    device = &Adapter->screens[SourceId].device;
    if (device->count > OD_MODE_LIMIT) {
        ExReleaseFastMutex(&Adapter->device_mutex);
        return STATUS_INVALID_PARAMETER;
    }
    for (i = 0; i < device->count; ++i) {
        OdModeSnapshotAdd(Snapshot, device->modes[i]);
    }
    Snapshot->activeValid = device->active_valid != 0;
    Snapshot->pendingValid = device->pending_seq != 0;
    if (Snapshot->activeValid) {
        Snapshot->active = device->active;
        OdModeSnapshotAdd(Snapshot, device->active);
    }
    if (Snapshot->pendingValid) {
        Snapshot->pending = device->pending_mode;
        OdModeSnapshotAdd(Snapshot, device->pending_mode);
    }
    ExReleaseFastMutex(&Adapter->device_mutex);
    return STATUS_SUCCESS;
}

static BOOLEAN
OdIsModeSupported(const OD_MODE_SNAPSHOT *Snapshot, UINT Width, UINT Height)
{
    return Snapshot != NULL && Width != 0 && Height != 0 &&
           OdModeSnapshotContains(Snapshot, Width, Height);
}

static VOID
OdFillSignalInfo(D3DKMDT_VIDEO_SIGNAL_INFO *Signal, UINT Width, UINT Height)
{
    RtlZeroMemory(Signal, sizeof(*Signal));
    Signal->TotalSize.cx = Width;
    Signal->TotalSize.cy = Height;
    Signal->ActiveSize.cx = Width;
    Signal->ActiveSize.cy = Height;
    Signal->VSyncFreq.Numerator = D3DKMDT_FREQUENCY_NOTSPECIFIED;
    Signal->VSyncFreq.Denominator = 1;
    Signal->HSyncFreq.Numerator = D3DKMDT_FREQUENCY_NOTSPECIFIED;
    Signal->HSyncFreq.Denominator = 1;
    Signal->PixelRate = D3DKMDT_FREQUENCY_NOTSPECIFIED;
    Signal->ScanLineOrdering = D3DDDI_VSSLO_PROGRESSIVE;
}

static VOID
OdFillSourceMode(D3DKMDT_VIDPN_SOURCE_MODE *Mode, UINT Width, UINT Height)
{
    D3DKMDT_VIDEO_PRESENT_SOURCE_MODE_ID id = Mode->Id;
    RtlZeroMemory(Mode, sizeof(*Mode));
    Mode->Id = id;
    Mode->Type = D3DKMDT_RMT_GRAPHICS;
    Mode->Format.Graphics.PrimSurfSize.cx = Width;
    Mode->Format.Graphics.PrimSurfSize.cy = Height;
    Mode->Format.Graphics.VisibleRegionSize = Mode->Format.Graphics.PrimSurfSize;
    Mode->Format.Graphics.Stride = Width * sizeof(ULONG);
    Mode->Format.Graphics.PixelFormat = D3DDDIFMT_A8R8G8B8;
    Mode->Format.Graphics.ColorBasis = D3DKMDT_CB_SRGB;
    Mode->Format.Graphics.PixelValueAccessMode = D3DKMDT_PVAM_DIRECT;
}

static VOID
OdFillTargetMode(D3DKMDT_VIDPN_TARGET_MODE *Mode, UINT Width, UINT Height)
{
    D3DKMDT_VIDEO_PRESENT_TARGET_MODE_ID id = Mode->Id;
    RtlZeroMemory(Mode, sizeof(*Mode));
    Mode->Id = id;
    OdFillSignalInfo(&Mode->VideoSignalInfo, Width, Height);
    Mode->Preference = D3DKMDT_MP_NOTPREFERRED;
}

static BOOLEAN
OdIsSourceModeSupported(const OD_MODE_SNAPSHOT *Snapshot,
                        const D3DKMDT_VIDPN_SOURCE_MODE *Mode)
{
    UINT width, height;

    if (Mode == NULL || Mode->Type != D3DKMDT_RMT_GRAPHICS ||
        Mode->Format.Graphics.PixelFormat != D3DDDIFMT_A8R8G8B8 ||
        Mode->Format.Graphics.ColorBasis != D3DKMDT_CB_SRGB ||
        Mode->Format.Graphics.PixelValueAccessMode != D3DKMDT_PVAM_DIRECT) {
        return FALSE;
    }
    width = Mode->Format.Graphics.PrimSurfSize.cx;
    height = Mode->Format.Graphics.PrimSurfSize.cy;
    return width == Mode->Format.Graphics.VisibleRegionSize.cx &&
           height == Mode->Format.Graphics.VisibleRegionSize.cy &&
           OdIsModeSupported(Snapshot, width, height);
}

static BOOLEAN
OdIsTargetModeSupported(const OD_MODE_SNAPSHOT *Snapshot,
                        const D3DKMDT_VIDPN_TARGET_MODE *Mode)
{
    UINT width, height;

    if (Mode == NULL) return FALSE;
    width = Mode->VideoSignalInfo.ActiveSize.cx;
    height = Mode->VideoSignalInfo.ActiveSize.cy;
    return width == Mode->VideoSignalInfo.TotalSize.cx &&
           height == Mode->VideoSignalInfo.TotalSize.cy &&
           Mode->VideoSignalInfo.VSyncFreq.Numerator == D3DKMDT_FREQUENCY_NOTSPECIFIED &&
           Mode->VideoSignalInfo.VSyncFreq.Denominator == 1 &&
           Mode->VideoSignalInfo.HSyncFreq.Numerator == D3DKMDT_FREQUENCY_NOTSPECIFIED &&
           Mode->VideoSignalInfo.HSyncFreq.Denominator == 1 &&
           Mode->VideoSignalInfo.PixelRate == D3DKMDT_FREQUENCY_NOTSPECIFIED &&
           Mode->VideoSignalInfo.ScanLineOrdering == D3DDDI_VSSLO_PROGRESSIVE &&
           OdIsModeSupported(Snapshot, width, height);
}

static NTSTATUS
OdDisableVidPnSource(OD_ADAPTER *Adapter, UINT SourceId)
{
    if (SourceId >= Adapter->screen_count) return STATUS_INVALID_PARAMETER;
    return OdDisableSource(Adapter, SourceId);
}

static BOOLEAN
OdIsSupportedModePair(const OD_MODE_SNAPSHOT *Snapshot,
                      const D3DKMDT_VIDPN_SOURCE_MODE *Source,
                      const D3DKMDT_VIDPN_TARGET_MODE *Target)
{
    return OdIsSourceModeSupported(Snapshot, Source) &&
           OdIsTargetModeSupported(Snapshot, Target) &&
           Source->Format.Graphics.VisibleRegionSize.cx ==
               Target->VideoSignalInfo.ActiveSize.cx &&
           Source->Format.Graphics.VisibleRegionSize.cy ==
               Target->VideoSignalInfo.ActiveSize.cy;
}

static VOID
OdSetPathSupport(D3DKMDT_VIDPN_PRESENT_PATH *Path,
                 BOOLEAN UpdateScaling, BOOLEAN UpdateRotation)
{
    if (UpdateScaling) {
        RtlZeroMemory(&Path->ContentTransformation.ScalingSupport,
                      sizeof(Path->ContentTransformation.ScalingSupport));
        Path->ContentTransformation.ScalingSupport.Identity = 1;
    }
    if (UpdateRotation) {
        RtlZeroMemory(&Path->ContentTransformation.RotationSupport,
                      sizeof(Path->ContentTransformation.RotationSupport));
        Path->ContentTransformation.RotationSupport.Identity = 1;
    }
}

static NTSTATUS
OdValidateTopology(OD_ADAPTER *Adapter,
                   D3DKMDT_HVIDPNTOPOLOGY Topology,
                   const DXGK_VIDPNTOPOLOGY_INTERFACE *Interface,
                   BOOLEAN AllowUnpinned,
                   const DXGKARG_ENUMVIDPNCOFUNCMODALITY *EnumArgs)
{
    SIZE_T count = 0, i;
    ULONG sourceMask = 0, targetMask = 0;
    const D3DKMDT_VIDPN_PRESENT_PATH *path = NULL;
    NTSTATUS status, releaseStatus;

    status = Interface->pfnGetNumPaths(Topology, &count);
    if (!NT_SUCCESS(status)) return status;
    if (count > Adapter->screen_count || count > OD_SCREEN_LIMIT) {
        return STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
    }
    if (count == 0) return STATUS_SUCCESS;

    status = Interface->pfnAcquireFirstPathInfo(Topology, &path);
    if (!NT_SUCCESS(status)) return status;
    for (i = 0; i < count; ++i) {
        ULONG sourceBit, targetBit;
        const D3DKMDT_VIDPN_PRESENT_PATH *next = NULL;

        if (path == NULL || path->VidPnSourceId >= Adapter->screen_count ||
            path->VidPnTargetId >= Adapter->screen_count ||
            path->VidPnSourceId != path->VidPnTargetId) {
            status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
            goto cleanup;
        }
        sourceBit = 1u << path->VidPnSourceId;
        targetBit = 1u << path->VidPnTargetId;
        if ((sourceMask & sourceBit) != 0 || (targetMask & targetBit) != 0) {
            status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
            goto cleanup;
        }
        sourceMask |= sourceBit;
        targetMask |= targetBit;

        if ((path->ContentTransformation.Scaling != D3DKMDT_VPPS_IDENTITY &&
             path->ContentTransformation.Scaling != D3DKMDT_VPPS_UNPINNED) ||
            (path->ContentTransformation.Rotation != D3DKMDT_VPPR_IDENTITY &&
             path->ContentTransformation.Rotation != D3DKMDT_VPPR_UNPINNED) ||
            ((!AllowUnpinned ||
              (EnumArgs != NULL && EnumArgs->EnumPivotType == D3DKMDT_EPT_SCALING &&
               EnumArgs->EnumPivot.VidPnSourceId == path->VidPnSourceId &&
               EnumArgs->EnumPivot.VidPnTargetId == path->VidPnTargetId)) &&
             path->ContentTransformation.Scaling == D3DKMDT_VPPS_UNPINNED &&
             !path->ContentTransformation.ScalingSupport.Identity) ||
            ((!AllowUnpinned ||
              (EnumArgs != NULL && EnumArgs->EnumPivotType == D3DKMDT_EPT_ROTATION &&
               EnumArgs->EnumPivot.VidPnSourceId == path->VidPnSourceId &&
               EnumArgs->EnumPivot.VidPnTargetId == path->VidPnTargetId)) &&
             path->ContentTransformation.Rotation == D3DKMDT_VPPR_UNPINNED &&
             !path->ContentTransformation.RotationSupport.Identity)) {
            status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
            goto cleanup;
        }

        if (i + 1 < count) {
            status = Interface->pfnAcquireNextPathInfo(Topology, path, &next);
            releaseStatus = Interface->pfnReleasePathInfo(Topology, path);
            path = NULL;
            if (!NT_SUCCESS(releaseStatus)) {
                if (next != NULL) Interface->pfnReleasePathInfo(Topology, next);
                return releaseStatus;
            }
            if (!NT_SUCCESS(status)) {
                if (next != NULL) Interface->pfnReleasePathInfo(Topology, next);
                return status;
            }
            path = next;
        } else {
            releaseStatus = Interface->pfnReleasePathInfo(Topology, path);
            path = NULL;
            if (!NT_SUCCESS(releaseStatus)) return releaseStatus;
        }
    }
    return STATUS_SUCCESS;

cleanup:
    if (path != NULL) {
        releaseStatus = Interface->pfnReleasePathInfo(Topology, path);
        if (NT_SUCCESS(status) && !NT_SUCCESS(releaseStatus)) status = releaseStatus;
    }
    return status;
}

static NTSTATUS
OdSourceSetContainsSize(const OD_MODE_SNAPSHOT *Snapshot,
                        const DXGK_VIDPNSOURCEMODESET_INTERFACE *Interface,
                        D3DKMDT_HVIDPNSOURCEMODESET Set,
                        UINT Width, UINT Height, BOOLEAN *Found)
{
    const D3DKMDT_VIDPN_SOURCE_MODE *mode = NULL;
    NTSTATUS status;
    *Found = FALSE;

    status = Interface->pfnAcquireFirstModeInfo(Set, &mode);
    if (!NT_SUCCESS(status)) {
        if (mode != NULL) Interface->pfnReleaseModeInfo(Set, mode);
        return status;
    }
    while (mode != NULL) {
        const D3DKMDT_VIDPN_SOURCE_MODE *next = NULL;
        NTSTATUS nextStatus;
        if (OdIsSourceModeSupported(Snapshot, mode) &&
            mode->Format.Graphics.VisibleRegionSize.cx == Width &&
            mode->Format.Graphics.VisibleRegionSize.cy == Height) {
            *Found = TRUE;
        }
        nextStatus = Interface->pfnAcquireNextModeInfo(Set, mode, &next);
        status = Interface->pfnReleaseModeInfo(Set, mode);
        if (!NT_SUCCESS(status)) {
            if (next != NULL) Interface->pfnReleaseModeInfo(Set, next);
            return status;
        }
        if (!NT_SUCCESS(nextStatus)) {
            if (next != NULL) Interface->pfnReleaseModeInfo(Set, next);
            return nextStatus;
        }
        mode = next;
    }
    return STATUS_SUCCESS;
}

static NTSTATUS
OdTargetSetContainsSize(const OD_MODE_SNAPSHOT *Snapshot,
                        const DXGK_VIDPNTARGETMODESET_INTERFACE *Interface,
                        D3DKMDT_HVIDPNTARGETMODESET Set,
                        UINT Width, UINT Height, BOOLEAN *Found)
{
    const D3DKMDT_VIDPN_TARGET_MODE *mode = NULL;
    NTSTATUS status;
    *Found = FALSE;

    status = Interface->pfnAcquireFirstModeInfo(Set, &mode);
    if (!NT_SUCCESS(status)) {
        if (mode != NULL) Interface->pfnReleaseModeInfo(Set, mode);
        return status;
    }
    while (mode != NULL) {
        const D3DKMDT_VIDPN_TARGET_MODE *next = NULL;
        NTSTATUS nextStatus;
        if (OdIsTargetModeSupported(Snapshot, mode) &&
            mode->VideoSignalInfo.ActiveSize.cx == Width &&
            mode->VideoSignalInfo.ActiveSize.cy == Height) {
            *Found = TRUE;
        }
        nextStatus = Interface->pfnAcquireNextModeInfo(Set, mode, &next);
        status = Interface->pfnReleaseModeInfo(Set, mode);
        if (!NT_SUCCESS(status)) {
            if (next != NULL) Interface->pfnReleaseModeInfo(Set, next);
            return status;
        }
        if (!NT_SUCCESS(nextStatus)) {
            if (next != NULL) Interface->pfnReleaseModeInfo(Set, next);
            return nextStatus;
        }
        mode = next;
    }
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY
OdIsSupportedVidPn(const HANDLE hAdapter, DXGKARG_ISSUPPORTEDVIDPN *Args)
{
    OD_ADAPTER *adapter = (OD_ADAPTER *)hAdapter;
    const DXGK_VIDPN_INTERFACE *vidpn = NULL;
    const DXGK_VIDPNTOPOLOGY_INTERFACE *topologyInterface = NULL;
    D3DKMDT_HVIDPNTOPOLOGY topology;
    const D3DKMDT_VIDPN_PRESENT_PATH *path = NULL;
    OD_MODE_SNAPSHOT snapshots[OD_SCREEN_LIMIT];
    SIZE_T count = 0, i;
    NTSTATUS status, cleanupStatus;
    BOOLEAN supported = TRUE;
    UINT sourceId;

    if (adapter == NULL || Args == NULL || Args->hDesiredVidPn == NULL ||
        !adapter->started || adapter->screen_count == 0 ||
        adapter->screen_count > OD_SCREEN_LIMIT) {
        return STATUS_INVALID_PARAMETER;
    }
    Args->IsVidPnSupported = FALSE;
    status = adapter->dxgk.DxgkCbQueryVidPnInterface(
        Args->hDesiredVidPn, OD_VIDPN_INTERFACE_VERSION, &vidpn);
    if (!NT_SUCCESS(status)) return status;
    status = vidpn->pfnGetTopology(Args->hDesiredVidPn, &topology,
                                   &topologyInterface);
    if (!NT_SUCCESS(status)) return status;
    status = topologyInterface->pfnGetNumPaths(topology, &count);
    if (!NT_SUCCESS(status)) return status;
    status = OdValidateTopology(adapter, topology, topologyInterface, FALSE, NULL);
    if (!NT_SUCCESS(status)) {
        if (status == STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED) return STATUS_SUCCESS;
        return status;
    }
    for (sourceId = 0; sourceId < adapter->screen_count; ++sourceId) {
        status = OdTakeModeSnapshot(adapter, sourceId, &snapshots[sourceId]);
        if (!NT_SUCCESS(status)) return status;
    }
    if (count == 0) {
        Args->IsVidPnSupported = TRUE;
        return STATUS_SUCCESS;
    }
    status = topologyInterface->pfnAcquireFirstPathInfo(topology, &path);
    if (!NT_SUCCESS(status)) return status;
    for (i = 0; i < count; ++i) {
        const DXGK_VIDPNSOURCEMODESET_INTERFACE *sourceInterface = NULL;
        const DXGK_VIDPNTARGETMODESET_INTERFACE *targetInterface = NULL;
        D3DKMDT_HVIDPNSOURCEMODESET sourceSet = NULL;
        D3DKMDT_HVIDPNTARGETMODESET targetSet = NULL;
        const D3DKMDT_VIDPN_SOURCE_MODE *sourceMode = NULL;
        const D3DKMDT_VIDPN_TARGET_MODE *targetMode = NULL;
        const D3DKMDT_VIDPN_PRESENT_PATH *next = NULL;
        BOOLEAN sourceAcquired = FALSE, targetAcquired = FALSE;

        if (path == NULL) return STATUS_SUCCESS;
        sourceId = path->VidPnSourceId;
        status = vidpn->pfnAcquireSourceModeSet(Args->hDesiredVidPn,
            sourceId, &sourceSet, &sourceInterface);
        if (NT_SUCCESS(status)) {
            sourceAcquired = TRUE;
            status = sourceInterface->pfnAcquirePinnedModeInfo(sourceSet, &sourceMode);
        }
        if (NT_SUCCESS(status)) {
            status = vidpn->pfnAcquireTargetModeSet(Args->hDesiredVidPn,
                path->VidPnTargetId, &targetSet, &targetInterface);
            if (NT_SUCCESS(status)) {
                targetAcquired = TRUE;
                status = targetInterface->pfnAcquirePinnedModeInfo(targetSet, &targetMode);
            }
        }
        if (NT_SUCCESS(status) &&
            ((sourceMode != NULL && !OdIsSourceModeSupported(&snapshots[sourceId], sourceMode)) ||
             (targetMode != NULL && !OdIsTargetModeSupported(&snapshots[sourceId], targetMode)) ||
             (sourceMode != NULL && targetMode != NULL &&
              !OdIsSupportedModePair(&snapshots[sourceId], sourceMode, targetMode)))) {
            supported = FALSE;
        }
        if (targetMode != NULL) {
            cleanupStatus = targetInterface->pfnReleaseModeInfo(targetSet, targetMode);
            if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
        }
        if (sourceMode != NULL) {
            cleanupStatus = sourceInterface->pfnReleaseModeInfo(sourceSet, sourceMode);
            if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
        }
        if (targetAcquired) {
            cleanupStatus = vidpn->pfnReleaseTargetModeSet(Args->hDesiredVidPn, targetSet);
            if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
        }
        if (sourceAcquired) {
            cleanupStatus = vidpn->pfnReleaseSourceModeSet(Args->hDesiredVidPn, sourceSet);
            if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
        }
        if (!NT_SUCCESS(status)) {
            topologyInterface->pfnReleasePathInfo(topology, path);
            return status;
        }
        cleanupStatus = topologyInterface->pfnAcquireNextPathInfo(topology, path, &next);
        status = topologyInterface->pfnReleasePathInfo(topology, path);
        path = NULL;
        if (!NT_SUCCESS(status)) {
            if (next != NULL) topologyInterface->pfnReleasePathInfo(topology, next);
            return status;
        }
        if (i + 1 < count) {
            if (!NT_SUCCESS(cleanupStatus)) return cleanupStatus;
            path = next;
        }
    }
    Args->IsVidPnSupported = supported;
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY
OdEnumVidPnCofuncModality(const HANDLE hAdapter,
                          const DXGKARG_ENUMVIDPNCOFUNCMODALITY *Args)
{
    OD_ADAPTER *adapter = (OD_ADAPTER *)hAdapter;
    const DXGK_VIDPN_INTERFACE *vidpn = NULL;
    const DXGK_VIDPNTOPOLOGY_INTERFACE *topologyInterface = NULL;
    D3DKMDT_HVIDPNTOPOLOGY topology;
    const D3DKMDT_VIDPN_PRESENT_PATH *path = NULL;
    OD_MODE_SNAPSHOT snapshots[OD_SCREEN_LIMIT];
    NTSTATUS status, releaseStatus;
    UINT i, sourceId;
    SIZE_T pathCount = 0;

    if (adapter == NULL || Args == NULL || Args->hConstrainingVidPn == NULL ||
        !adapter->started || adapter->screen_count == 0 ||
        adapter->screen_count > OD_SCREEN_LIMIT) return STATUS_INVALID_PARAMETER;
    status = adapter->dxgk.DxgkCbQueryVidPnInterface(
        Args->hConstrainingVidPn, OD_VIDPN_INTERFACE_VERSION, &vidpn);
    if (!NT_SUCCESS(status)) return status;
    status = vidpn->pfnGetTopology(Args->hConstrainingVidPn, &topology,
                                   &topologyInterface);
    if (!NT_SUCCESS(status)) return status;
    status = topologyInterface->pfnGetNumPaths(topology, &pathCount);
    if (!NT_SUCCESS(status)) return status;
    status = OdValidateTopology(adapter, topology, topologyInterface, TRUE, Args);
    if (!NT_SUCCESS(status)) return status;
    for (sourceId = 0; sourceId < adapter->screen_count; ++sourceId) {
        status = OdTakeModeSnapshot(adapter, sourceId, &snapshots[sourceId]);
        if (!NT_SUCCESS(status)) return status;
    }
    if (pathCount == 0) return STATUS_SUCCESS;
    status = topologyInterface->pfnAcquireFirstPathInfo(topology, &path);
    if (!NT_SUCCESS(status)) return status;
    for (i = 0; i < pathCount; ++i) {
        D3DKMDT_VIDPN_PRESENT_PATH pathCopy;
        const D3DKMDT_VIDPN_PRESENT_PATH *next = NULL;
        const DXGK_VIDPNSOURCEMODESET_INTERFACE *sourceInterface = NULL;
        const DXGK_VIDPNTARGETMODESET_INTERFACE *targetInterface = NULL;
        const DXGK_VIDPNSOURCEMODESET_INTERFACE *newSourceInterface = NULL;
        const DXGK_VIDPNTARGETMODESET_INTERFACE *newTargetInterface = NULL;
        D3DKMDT_HVIDPNSOURCEMODESET sourceSet = NULL, newSourceSet = NULL;
        D3DKMDT_HVIDPNTARGETMODESET targetSet = NULL, newTargetSet = NULL;
        const D3DKMDT_VIDPN_SOURCE_MODE *pinnedSource = NULL;
        const D3DKMDT_VIDPN_TARGET_MODE *pinnedTarget = NULL;
        BOOLEAN sourceAcquired = FALSE, targetAcquired = FALSE;
        BOOLEAN addSource, addTarget, sourcePivot, targetPivot;
        BOOLEAN updateScaling, updateRotation;
        UINT modesIndex, currentSource, currentTarget;

        if (path == NULL) return STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
        pathCopy = *path;
        currentSource = pathCopy.VidPnSourceId;
        currentTarget = pathCopy.VidPnTargetId;
        updateScaling = pathCopy.ContentTransformation.Scaling == D3DKMDT_VPPS_UNPINNED &&
            !(Args->EnumPivotType == D3DKMDT_EPT_SCALING &&
              Args->EnumPivot.VidPnSourceId == currentSource &&
              Args->EnumPivot.VidPnTargetId == currentTarget);
        updateRotation = pathCopy.ContentTransformation.Rotation == D3DKMDT_VPPR_UNPINNED &&
            !(Args->EnumPivotType == D3DKMDT_EPT_ROTATION &&
              Args->EnumPivot.VidPnSourceId == currentSource &&
              Args->EnumPivot.VidPnTargetId == currentTarget);
        if (updateScaling || updateRotation) {
            OdSetPathSupport(&pathCopy, updateScaling, updateRotation);
            status = topologyInterface->pfnUpdatePathSupportInfo(topology, &pathCopy);
            if (!NT_SUCCESS(status)) goto path_cleanup;
        }
        status = vidpn->pfnAcquireSourceModeSet(Args->hConstrainingVidPn,
            currentSource, &sourceSet, &sourceInterface);
        if (!NT_SUCCESS(status)) goto path_cleanup;
        sourceAcquired = TRUE;
        status = vidpn->pfnAcquireTargetModeSet(Args->hConstrainingVidPn,
            currentTarget, &targetSet, &targetInterface);
        if (!NT_SUCCESS(status)) goto path_cleanup;
        targetAcquired = TRUE;
        status = sourceInterface->pfnAcquirePinnedModeInfo(sourceSet, &pinnedSource);
        if (!NT_SUCCESS(status)) goto path_cleanup;
        status = targetInterface->pfnAcquirePinnedModeInfo(targetSet, &pinnedTarget);
        if (!NT_SUCCESS(status)) goto path_cleanup;
        if ((pinnedSource != NULL && !OdIsSourceModeSupported(&snapshots[currentSource], pinnedSource)) ||
            (pinnedTarget != NULL && !OdIsTargetModeSupported(&snapshots[currentSource], pinnedTarget)) ||
            (pinnedSource != NULL && pinnedTarget != NULL &&
             !OdIsSupportedModePair(&snapshots[currentSource], pinnedSource, pinnedTarget))) {
            status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
            goto path_cleanup;
        }
        sourcePivot = Args->EnumPivotType == D3DKMDT_EPT_VIDPNSOURCE &&
            Args->EnumPivot.VidPnSourceId == currentSource;
        targetPivot = Args->EnumPivotType == D3DKMDT_EPT_VIDPNTARGET &&
            Args->EnumPivot.VidPnTargetId == currentTarget;
        addSource = pinnedSource == NULL && !sourcePivot;
        addTarget = pinnedTarget == NULL && !targetPivot;
        if (addSource) {
            status = vidpn->pfnCreateNewSourceModeSet(Args->hConstrainingVidPn,
                currentSource, &newSourceSet, &newSourceInterface);
            if (!NT_SUCCESS(status)) goto path_cleanup;
        }
        if (addTarget) {
            status = vidpn->pfnCreateNewTargetModeSet(Args->hConstrainingVidPn,
                currentTarget, &newTargetSet, &newTargetInterface);
            if (!NT_SUCCESS(status)) goto path_cleanup;
        }
        for (modesIndex = 0; modesIndex < snapshots[currentSource].count; ++modesIndex) {
            OD_MODE mode = snapshots[currentSource].modes[modesIndex];
            BOOLEAN sourceAllowed = TRUE, targetAllowed = TRUE, found = FALSE;
            if (addSource) {
                if (pinnedTarget != NULL) {
                    sourceAllowed = pinnedTarget->VideoSignalInfo.ActiveSize.cx == mode.width &&
                        pinnedTarget->VideoSignalInfo.ActiveSize.cy == mode.height;
                } else if (targetPivot) {
                    status = OdTargetSetContainsSize(&snapshots[currentSource], targetInterface,
                        targetSet, mode.width, mode.height, &found);
                    if (!NT_SUCCESS(status)) goto path_cleanup;
                    sourceAllowed = found;
                }
                if (sourceAllowed) {
                    D3DKMDT_VIDPN_SOURCE_MODE *newMode = NULL;
                    status = newSourceInterface->pfnCreateNewModeInfo(newSourceSet, &newMode);
                    if (!NT_SUCCESS(status)) {
                        if (newMode != NULL) newSourceInterface->pfnReleaseModeInfo(newSourceSet, newMode);
                        goto path_cleanup;
                    }
                    OdFillSourceMode(newMode, mode.width, mode.height);
                    status = newSourceInterface->pfnAddMode(newSourceSet, newMode);
                    if (!NT_SUCCESS(status)) {
                        newSourceInterface->pfnReleaseModeInfo(newSourceSet, newMode);
                        goto path_cleanup;
                    }
                }
            }
            if (addTarget) {
                if (pinnedSource != NULL) {
                    targetAllowed = pinnedSource->Format.Graphics.VisibleRegionSize.cx == mode.width &&
                        pinnedSource->Format.Graphics.VisibleRegionSize.cy == mode.height;
                } else if (sourcePivot) {
                    status = OdSourceSetContainsSize(&snapshots[currentSource], sourceInterface,
                        sourceSet, mode.width, mode.height, &found);
                    if (!NT_SUCCESS(status)) goto path_cleanup;
                    targetAllowed = found;
                }
                if (targetAllowed) {
                    D3DKMDT_VIDPN_TARGET_MODE *newMode = NULL;
                    status = newTargetInterface->pfnCreateNewModeInfo(newTargetSet, &newMode);
                    if (!NT_SUCCESS(status)) {
                        if (newMode != NULL) newTargetInterface->pfnReleaseModeInfo(newTargetSet, newMode);
                        goto path_cleanup;
                    }
                    OdFillTargetMode(newMode, mode.width, mode.height);
                    status = newTargetInterface->pfnAddMode(newTargetSet, newMode);
                    if (!NT_SUCCESS(status)) {
                        newTargetInterface->pfnReleaseModeInfo(newTargetSet, newMode);
                        goto path_cleanup;
                    }
                }
            }
        }
        if (addSource) {
            status = vidpn->pfnAssignSourceModeSet(Args->hConstrainingVidPn,
                currentSource, newSourceSet);
            if (!NT_SUCCESS(status)) goto path_cleanup;
            newSourceSet = NULL;
        }
        if (addTarget) {
            status = vidpn->pfnAssignTargetModeSet(Args->hConstrainingVidPn,
                currentTarget, newTargetSet);
            if (!NT_SUCCESS(status)) goto path_cleanup;
            newTargetSet = NULL;
        }
        status = STATUS_SUCCESS;

path_cleanup:
        if (newTargetSet != NULL) {
            releaseStatus = vidpn->pfnReleaseTargetModeSet(Args->hConstrainingVidPn, newTargetSet);
            if (NT_SUCCESS(status) && !NT_SUCCESS(releaseStatus)) status = releaseStatus;
        }
        if (newSourceSet != NULL) {
            releaseStatus = vidpn->pfnReleaseSourceModeSet(Args->hConstrainingVidPn, newSourceSet);
            if (NT_SUCCESS(status) && !NT_SUCCESS(releaseStatus)) status = releaseStatus;
        }
        if (pinnedTarget != NULL) {
            releaseStatus = targetInterface->pfnReleaseModeInfo(targetSet, pinnedTarget);
            if (NT_SUCCESS(status) && !NT_SUCCESS(releaseStatus)) status = releaseStatus;
        }
        if (pinnedSource != NULL) {
            releaseStatus = sourceInterface->pfnReleaseModeInfo(sourceSet, pinnedSource);
            if (NT_SUCCESS(status) && !NT_SUCCESS(releaseStatus)) status = releaseStatus;
        }
        if (targetAcquired) {
            releaseStatus = vidpn->pfnReleaseTargetModeSet(Args->hConstrainingVidPn, targetSet);
            if (NT_SUCCESS(status) && !NT_SUCCESS(releaseStatus)) status = releaseStatus;
        }
        if (sourceAcquired) {
            releaseStatus = vidpn->pfnReleaseSourceModeSet(Args->hConstrainingVidPn, sourceSet);
            if (NT_SUCCESS(status) && !NT_SUCCESS(releaseStatus)) status = releaseStatus;
        }
        if (!NT_SUCCESS(status)) {
            topologyInterface->pfnReleasePathInfo(topology, path);
            return status;
        }
        if (i + 1 < pathCount) {
            status = topologyInterface->pfnAcquireNextPathInfo(topology, path, &next);
            releaseStatus = topologyInterface->pfnReleasePathInfo(topology, path);
            path = NULL;
            if (!NT_SUCCESS(releaseStatus)) {
                if (next != NULL) topologyInterface->pfnReleasePathInfo(topology, next);
                return releaseStatus;
            }
            if (!NT_SUCCESS(status)) {
                if (next != NULL) topologyInterface->pfnReleasePathInfo(topology, next);
                return status;
            }
            path = next;
        } else {
            releaseStatus = topologyInterface->pfnReleasePathInfo(topology, path);
            path = NULL;
            if (!NT_SUCCESS(releaseStatus)) return releaseStatus;
        }
    }
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY
OdRecommendFunctionalVidPn(const HANDLE hAdapter,
                           const DXGKARG_RECOMMENDFUNCTIONALVIDPN *Args)
{
    UNREFERENCED_PARAMETER(hAdapter);
    UNREFERENCED_PARAMETER(Args);
    return STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN;
}

NTSTATUS APIENTRY
OdCommitVidPn(const HANDLE hAdapter, const DXGKARG_COMMITVIDPN *Args)
{
    OD_ADAPTER *adapter = (OD_ADAPTER *)hAdapter;
    const DXGK_VIDPN_INTERFACE *vidpn = NULL;
    const DXGK_VIDPNTOPOLOGY_INTERFACE *topologyInterface = NULL;
    D3DKMDT_HVIDPNTOPOLOGY topology;
    const D3DKMDT_VIDPN_PRESENT_PATH *path = NULL;
    const D3DKMDT_VIDPN_PRESENT_PATH *next = NULL;
    const DXGK_VIDPNSOURCEMODESET_INTERFACE *sourceInterface = NULL;
    const DXGK_VIDPNTARGETMODESET_INTERFACE *targetInterface = NULL;
    D3DKMDT_HVIDPNSOURCEMODESET sourceSet = NULL;
    D3DKMDT_HVIDPNTARGETMODESET targetSet = NULL;
    const D3DKMDT_VIDPN_SOURCE_MODE *sourceMode = NULL;
    const D3DKMDT_VIDPN_TARGET_MODE *targetMode = NULL;
    OD_MODE_SNAPSHOT snapshot;
    NTSTATUS status, cleanupStatus;
    SIZE_T pathCount = 0, i;
    BOOLEAN sourceAcquired = FALSE, targetAcquired = FALSE;
    UINT width, height;
    UINT sourceId;

    if (adapter == NULL || Args == NULL || Args->hFunctionalVidPn == NULL ||
        !adapter->started || adapter->screen_count == 0 ||
        adapter->screen_count > OD_SCREEN_LIMIT ||
        Args->AffectedVidPnSourceId >= adapter->screen_count) return STATUS_INVALID_PARAMETER;
    sourceId = Args->AffectedVidPnSourceId;
    if (Args->Flags.PathPoweredOff) return OdDisableVidPnSource(adapter, sourceId);
    status = adapter->dxgk.DxgkCbQueryVidPnInterface(
        Args->hFunctionalVidPn, OD_VIDPN_INTERFACE_VERSION, &vidpn);
    if (!NT_SUCCESS(status)) return status;
    status = vidpn->pfnGetTopology(Args->hFunctionalVidPn, &topology,
                                   &topologyInterface);
    if (!NT_SUCCESS(status)) return status;
    status = topologyInterface->pfnGetNumPaths(topology, &pathCount);
    if (!NT_SUCCESS(status)) return status;
    status = OdValidateTopology(adapter, topology, topologyInterface, FALSE, NULL);
    if (!NT_SUCCESS(status)) return status;
    if (pathCount == 0) return OdDisableVidPnSource(adapter, sourceId);
    status = topologyInterface->pfnAcquireFirstPathInfo(topology, &path);
    if (!NT_SUCCESS(status)) return status;
    for (i = 0; i < pathCount; ++i) {
        if (path == NULL) return STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
        if (path->VidPnSourceId == sourceId) break;
        if (i + 1 == pathCount) break;
        status = topologyInterface->pfnAcquireNextPathInfo(topology, path, &next);
        cleanupStatus = topologyInterface->pfnReleasePathInfo(topology, path);
        path = NULL;
        if (!NT_SUCCESS(cleanupStatus)) {
            if (next != NULL) topologyInterface->pfnReleasePathInfo(topology, next);
            return cleanupStatus;
        }
        if (!NT_SUCCESS(status)) return status;
        path = next;
    }
    if (path == NULL || path->VidPnSourceId != sourceId) {
        if (path != NULL) {
            cleanupStatus = topologyInterface->pfnReleasePathInfo(topology, path);
            path = NULL;
            if (!NT_SUCCESS(cleanupStatus)) return cleanupStatus;
        }
        return OdDisableVidPnSource(adapter, sourceId);
    }
    if (path->ContentTransformation.Scaling != D3DKMDT_VPPS_IDENTITY ||
        path->ContentTransformation.Rotation != D3DKMDT_VPPR_IDENTITY) {
        cleanupStatus = topologyInterface->pfnReleasePathInfo(topology, path);
        path = NULL;
        return NT_SUCCESS(cleanupStatus) ?
            STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED : cleanupStatus;
    }
    status = vidpn->pfnAcquireSourceModeSet(Args->hFunctionalVidPn,
        sourceId, &sourceSet, &sourceInterface);
    if (!NT_SUCCESS(status)) goto cleanup;
    sourceAcquired = TRUE;
    status = vidpn->pfnAcquireTargetModeSet(Args->hFunctionalVidPn,
        path->VidPnTargetId, &targetSet, &targetInterface);
    if (!NT_SUCCESS(status)) goto cleanup;
    targetAcquired = TRUE;
    status = sourceInterface->pfnAcquirePinnedModeInfo(sourceSet, &sourceMode);
    if (!NT_SUCCESS(status)) goto cleanup;
    status = targetInterface->pfnAcquirePinnedModeInfo(targetSet, &targetMode);
    if (!NT_SUCCESS(status)) goto cleanup;
    status = OdTakeModeSnapshot(adapter, sourceId, &snapshot);
    if (!NT_SUCCESS(status)) goto cleanup;
    if (sourceMode == NULL || targetMode == NULL ||
        !OdIsSupportedModePair(&snapshot, sourceMode, targetMode)) {
        status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
        goto cleanup;
    }
    width = sourceMode->Format.Graphics.VisibleRegionSize.cx;
    height = sourceMode->Format.Graphics.VisibleRegionSize.cy;
    status = OdApplyMode(adapter, sourceId, width, height);

cleanup:
    if (targetMode != NULL) {
        cleanupStatus = targetInterface->pfnReleaseModeInfo(targetSet, targetMode);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (sourceMode != NULL) {
        cleanupStatus = sourceInterface->pfnReleaseModeInfo(sourceSet, sourceMode);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (targetAcquired) {
        cleanupStatus = vidpn->pfnReleaseTargetModeSet(Args->hFunctionalVidPn, targetSet);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (sourceAcquired) {
        cleanupStatus = vidpn->pfnReleaseSourceModeSet(Args->hFunctionalVidPn, sourceSet);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (path != NULL) {
        cleanupStatus = topologyInterface->pfnReleasePathInfo(topology, path);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    return status;
}

NTSTATUS APIENTRY
OdUpdateActiveVidPnPresentPath(const HANDLE hAdapter,
                               const DXGKARG_UPDATEACTIVEVIDPNPRESENTPATH *Args)
{
    OD_ADAPTER *adapter = (OD_ADAPTER *)hAdapter;
    if (adapter == NULL || Args == NULL || !adapter->started ||
        adapter->screen_count == 0 || adapter->screen_count > OD_SCREEN_LIMIT) {
        return STATUS_INVALID_PARAMETER;
    }
    if (Args->VidPnPresentPathInfo.VidPnSourceId >= adapter->screen_count ||
        Args->VidPnPresentPathInfo.VidPnTargetId >= adapter->screen_count ||
        Args->VidPnPresentPathInfo.VidPnSourceId != Args->VidPnPresentPathInfo.VidPnTargetId ||
        Args->VidPnPresentPathInfo.ContentTransformation.Scaling != D3DKMDT_VPPS_IDENTITY ||
        Args->VidPnPresentPathInfo.ContentTransformation.Rotation != D3DKMDT_VPPR_IDENTITY) {
        return STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
    }
    return STATUS_SUCCESS;
}

NTSTATUS APIENTRY
OdRecommendMonitorModes(const HANDLE hAdapter,
                        const DXGKARG_RECOMMENDMONITORMODES *Args)
{
    OD_ADAPTER *adapter = (OD_ADAPTER *)hAdapter;
    const DXGK_MONITORSOURCEMODESET_INTERFACE *interface;
    OD_MODE_SNAPSHOT snapshot;
    UINT i, targetId;
    NTSTATUS status = STATUS_SUCCESS;

    if (adapter == NULL || Args == NULL || !adapter->started ||
        adapter->screen_count == 0 || adapter->screen_count > OD_SCREEN_LIMIT ||
        Args->VideoPresentTargetId >= adapter->screen_count ||
        Args->pMonitorSourceModeSetInterface == NULL) return STATUS_INVALID_PARAMETER;
    targetId = Args->VideoPresentTargetId;
    status = OdTakeModeSnapshot(adapter, targetId, &snapshot);
    if (!NT_SUCCESS(status)) return status;
    interface = Args->pMonitorSourceModeSetInterface;
    for (i = 0; i < snapshot.count; ++i) {
        D3DKMDT_MONITOR_SOURCE_MODE *mode = NULL;
        OD_MODE current = snapshot.modes[i];
        D3DKMDT_MONITOR_SOURCE_MODE_ID id;
        status = interface->pfnCreateNewModeInfo(Args->hMonitorSourceModeSet, &mode);
        if (!NT_SUCCESS(status)) break;
        id = mode->Id;
        RtlZeroMemory(mode, sizeof(*mode));
        mode->Id = id;
        OdFillSignalInfo(&mode->VideoSignalInfo, current.width, current.height);
        mode->ColorBasis = D3DKMDT_CB_SRGB;
        mode->ColorCoeffDynamicRanges.FirstChannel = 8;
        mode->ColorCoeffDynamicRanges.SecondChannel = 8;
        mode->ColorCoeffDynamicRanges.ThirdChannel = 8;
        mode->Origin = D3DKMDT_MCO_DRIVER;
        mode->Preference =
            ((snapshot.pendingValid && snapshot.pending.width == current.width &&
              snapshot.pending.height == current.height) ||
             (snapshot.activeValid && snapshot.active.width == current.width &&
              snapshot.active.height == current.height))
                ? D3DKMDT_MP_PREFERRED : D3DKMDT_MP_NOTPREFERRED;
        status = interface->pfnAddMode(Args->hMonitorSourceModeSet, mode);
        if (!NT_SUCCESS(status)) {
            interface->pfnReleaseModeInfo(Args->hMonitorSourceModeSet, mode);
            break;
        }
    }
    return status;
}

NTSTATUS APIENTRY
OdQueryVidPnHardwareCapability(const HANDLE hAdapter,
                               DXGKARG_QUERYVIDPNHWCAPABILITY *Args)
{
    OD_ADAPTER *adapter = (OD_ADAPTER *)hAdapter;
    if (adapter == NULL || Args == NULL || !adapter->started ||
        Args->SourceId >= adapter->screen_count || Args->TargetId >= adapter->screen_count ||
        Args->SourceId != Args->TargetId) {
        return STATUS_INVALID_PARAMETER;
    }
    RtlZeroMemory(&Args->VidPnHWCaps, sizeof(Args->VidPnHWCaps));
    return STATUS_SUCCESS;
}
