#include "miniport.h"

#define OD_VIDPN_INTERFACE_VERSION DXGK_VIDPN_INTERFACE_VERSION_V1
#define OD_MONITOR_INTERFACE_VERSION DXGK_MONITOR_INTERFACE_VERSION_V1

static BOOLEAN
OdIsModeSupported(const OD_ADAPTER *Adapter, UINT Width, UINT Height)
{
    UINT i;

    if (Adapter == NULL || Width == 0 || Height == 0 ||
        Adapter->device.count > OD_MODE_LIMIT) {
        return FALSE;
    }

    for (i = 0; i < Adapter->device.count; ++i) {
        if (Adapter->device.modes[i].width == Width &&
            Adapter->device.modes[i].height == Height) {
            return TRUE;
        }
    }
    return FALSE;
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
OdIsSourceModeSupported(const OD_ADAPTER *Adapter,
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
           OdIsModeSupported(Adapter, width, height);
}

static BOOLEAN
OdIsTargetModeSupported(const OD_ADAPTER *Adapter,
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
           OdIsModeSupported(Adapter, width, height);
}

static NTSTATUS
OdHideVidPnSource(const HANDLE hAdapter)
{
    DXGKARG_SETVIDPNSOURCEVISIBILITY visibility;

    RtlZeroMemory(&visibility, sizeof(visibility));
    visibility.VidPnSourceId = OD_SOURCE_ID;
    return OdSetVidPnSourceVisibility(hAdapter, &visibility);
}

static BOOLEAN
OdIsSupportedModePair(const OD_ADAPTER *Adapter,
                      const D3DKMDT_VIDPN_SOURCE_MODE *Source,
                      const D3DKMDT_VIDPN_TARGET_MODE *Target)
{
    return OdIsSourceModeSupported(Adapter, Source) &&
           OdIsTargetModeSupported(Adapter, Target) &&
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
OdSourceSetContainsSize(const OD_ADAPTER *Adapter,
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
        if (OdIsSourceModeSupported(Adapter, mode) &&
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
OdTargetSetContainsSize(const OD_ADAPTER *Adapter,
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
        if (OdIsTargetModeSupported(Adapter, mode) &&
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
    const DXGK_VIDPNSOURCEMODESET_INTERFACE *sourceInterface = NULL;
    const DXGK_VIDPNTARGETMODESET_INTERFACE *targetInterface = NULL;
    D3DKMDT_HVIDPNTOPOLOGY topology;
    const D3DKMDT_VIDPN_PRESENT_PATH *path = NULL;
    D3DKMDT_HVIDPNSOURCEMODESET sourceSet;
    D3DKMDT_HVIDPNTARGETMODESET targetSet;
    const D3DKMDT_VIDPN_SOURCE_MODE *sourceMode = NULL;
    const D3DKMDT_VIDPN_TARGET_MODE *targetMode = NULL;
    SIZE_T count = 0;
    NTSTATUS status, cleanupStatus;
    BOOLEAN sourceAcquired = FALSE, targetAcquired = FALSE;

    if (adapter == NULL || Args == NULL || Args->hDesiredVidPn == NULL ||
        !adapter->started) {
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
    if (count == 0) {
        Args->IsVidPnSupported = TRUE;
        return STATUS_SUCCESS;
    }
    if (count != 1) return STATUS_SUCCESS;

    status = topologyInterface->pfnAcquireFirstPathInfo(topology, &path);
    if (!NT_SUCCESS(status)) return status;
    if (path == NULL || path->VidPnSourceId != OD_SOURCE_ID ||
        path->VidPnTargetId != OD_CHILD_UID ||
        (path->ContentTransformation.Scaling != D3DKMDT_VPPS_IDENTITY &&
         path->ContentTransformation.Scaling != D3DKMDT_VPPS_UNPINNED) ||
        (path->ContentTransformation.Rotation != D3DKMDT_VPPR_IDENTITY &&
         path->ContentTransformation.Rotation != D3DKMDT_VPPR_UNPINNED) ||
        (path->ContentTransformation.Scaling == D3DKMDT_VPPS_UNPINNED &&
         !path->ContentTransformation.ScalingSupport.Identity) ||
        (path->ContentTransformation.Rotation == D3DKMDT_VPPR_UNPINNED &&
         !path->ContentTransformation.RotationSupport.Identity)) {
        status = STATUS_SUCCESS;
        goto cleanup;
    }

    status = vidpn->pfnAcquireSourceModeSet(Args->hDesiredVidPn,
        OD_SOURCE_ID, &sourceSet, &sourceInterface);
    if (!NT_SUCCESS(status)) goto cleanup;
    sourceAcquired = TRUE;
    status = sourceInterface->pfnAcquirePinnedModeInfo(sourceSet, &sourceMode);
    if (!NT_SUCCESS(status)) goto cleanup;

    status = vidpn->pfnAcquireTargetModeSet(Args->hDesiredVidPn,
        OD_CHILD_UID, &targetSet, &targetInterface);
    if (!NT_SUCCESS(status)) goto cleanup;
    targetAcquired = TRUE;
    status = targetInterface->pfnAcquirePinnedModeInfo(targetSet, &targetMode);
    if (!NT_SUCCESS(status)) goto cleanup;

    if (sourceMode != NULL && !OdIsSourceModeSupported(adapter, sourceMode)) {
        status = STATUS_SUCCESS;
        goto cleanup;
    }
    if (targetMode != NULL && !OdIsTargetModeSupported(adapter, targetMode)) {
        status = STATUS_SUCCESS;
        goto cleanup;
    }
    if (sourceMode != NULL && targetMode != NULL &&
        !OdIsSupportedModePair(adapter, sourceMode, targetMode)) {
        status = STATUS_SUCCESS;
        goto cleanup;
    }
    Args->IsVidPnSupported = TRUE;
    status = STATUS_SUCCESS;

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
        cleanupStatus = vidpn->pfnReleaseTargetModeSet(Args->hDesiredVidPn, targetSet);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (sourceAcquired) {
        cleanupStatus = vidpn->pfnReleaseSourceModeSet(Args->hDesiredVidPn, sourceSet);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (path != NULL) {
        cleanupStatus = topologyInterface->pfnReleasePathInfo(topology, path);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    return status;
}

NTSTATUS APIENTRY
OdEnumVidPnCofuncModality(const HANDLE hAdapter,
                          const DXGKARG_ENUMVIDPNCOFUNCMODALITY *Args)
{
    OD_ADAPTER *adapter = (OD_ADAPTER *)hAdapter;
    const DXGK_VIDPN_INTERFACE *vidpn = NULL;
    const DXGK_VIDPNTOPOLOGY_INTERFACE *topologyInterface = NULL;
    const DXGK_VIDPNSOURCEMODESET_INTERFACE *sourceInterface = NULL;
    const DXGK_VIDPNTARGETMODESET_INTERFACE *targetInterface = NULL;
    D3DKMDT_HVIDPNTOPOLOGY topology;
    D3DKMDT_HVIDPNSOURCEMODESET sourceSet = NULL;
    D3DKMDT_HVIDPNTARGETMODESET targetSet = NULL;
    D3DKMDT_HVIDPNSOURCEMODESET newSourceSet = NULL;
    D3DKMDT_HVIDPNTARGETMODESET newTargetSet = NULL;
    const DXGK_VIDPNSOURCEMODESET_INTERFACE *newSourceInterface = NULL;
    const DXGK_VIDPNTARGETMODESET_INTERFACE *newTargetInterface = NULL;
    const D3DKMDT_VIDPN_PRESENT_PATH *path = NULL;
    D3DKMDT_VIDPN_PRESENT_PATH pathCopy;
    const D3DKMDT_VIDPN_SOURCE_MODE *pinnedSource = NULL;
    const D3DKMDT_VIDPN_TARGET_MODE *pinnedTarget = NULL;
    NTSTATUS status, cleanupStatus;
    UINT i;
    SIZE_T pathCount = 0;
    BOOLEAN sourceAcquired = FALSE, targetAcquired = FALSE;
    BOOLEAN updateScaling, updateRotation;
    BOOLEAN sourcePivot, targetPivot;
    BOOLEAN addSource, addTarget;

    if (adapter == NULL || Args == NULL || Args->hConstrainingVidPn == NULL ||
        !adapter->started ||
        adapter->device.count > OD_MODE_LIMIT) return STATUS_INVALID_PARAMETER;
    status = adapter->dxgk.DxgkCbQueryVidPnInterface(
        Args->hConstrainingVidPn, OD_VIDPN_INTERFACE_VERSION, &vidpn);
    if (!NT_SUCCESS(status)) return status;
    status = vidpn->pfnGetTopology(Args->hConstrainingVidPn, &topology,
                                   &topologyInterface);
    if (!NT_SUCCESS(status)) return status;
    status = topologyInterface->pfnGetNumPaths(topology, &pathCount);
    if (!NT_SUCCESS(status)) return status;
    if (pathCount == 0) return STATUS_SUCCESS;
    if (pathCount != 1) return STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
    status = topologyInterface->pfnAcquireFirstPathInfo(topology, &path);
    if (!NT_SUCCESS(status)) return status;
    if (path == NULL || path->VidPnSourceId != OD_SOURCE_ID ||
        path->VidPnTargetId != OD_CHILD_UID) {
        status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
        goto cleanup;
    }
    pathCopy = *path;
    if ((pathCopy.ContentTransformation.Scaling != D3DKMDT_VPPS_IDENTITY &&
         pathCopy.ContentTransformation.Scaling != D3DKMDT_VPPS_UNPINNED) ||
        (pathCopy.ContentTransformation.Rotation != D3DKMDT_VPPR_IDENTITY &&
         pathCopy.ContentTransformation.Rotation != D3DKMDT_VPPR_UNPINNED)) {
        status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
        goto cleanup;
    }
    updateScaling = pathCopy.ContentTransformation.Scaling == D3DKMDT_VPPS_UNPINNED &&
        !(Args->EnumPivotType == D3DKMDT_EPT_SCALING &&
          Args->EnumPivot.VidPnSourceId == OD_SOURCE_ID &&
          Args->EnumPivot.VidPnTargetId == OD_CHILD_UID);
    updateRotation = pathCopy.ContentTransformation.Rotation == D3DKMDT_VPPR_UNPINNED &&
        !(Args->EnumPivotType == D3DKMDT_EPT_ROTATION &&
          Args->EnumPivot.VidPnSourceId == OD_SOURCE_ID &&
          Args->EnumPivot.VidPnTargetId == OD_CHILD_UID);
    if ((!updateScaling &&
         pathCopy.ContentTransformation.Scaling == D3DKMDT_VPPS_UNPINNED &&
         !pathCopy.ContentTransformation.ScalingSupport.Identity) ||
        (!updateRotation &&
         pathCopy.ContentTransformation.Rotation == D3DKMDT_VPPR_UNPINNED &&
         !pathCopy.ContentTransformation.RotationSupport.Identity)) {
        status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
        goto cleanup;
    }
    if (updateScaling || updateRotation) {
        OdSetPathSupport(&pathCopy, updateScaling, updateRotation);
        status = topologyInterface->pfnUpdatePathSupportInfo(topology, &pathCopy);
        if (!NT_SUCCESS(status)) goto cleanup;
    }

    status = vidpn->pfnAcquireSourceModeSet(Args->hConstrainingVidPn,
        OD_SOURCE_ID, &sourceSet, &sourceInterface);
    if (!NT_SUCCESS(status)) goto cleanup;
    sourceAcquired = TRUE;
    status = vidpn->pfnAcquireTargetModeSet(Args->hConstrainingVidPn,
        OD_CHILD_UID, &targetSet, &targetInterface);
    if (!NT_SUCCESS(status)) goto cleanup;
    targetAcquired = TRUE;
    status = sourceInterface->pfnAcquirePinnedModeInfo(sourceSet, &pinnedSource);
    if (!NT_SUCCESS(status)) goto cleanup;
    status = targetInterface->pfnAcquirePinnedModeInfo(targetSet, &pinnedTarget);
    if (!NT_SUCCESS(status)) goto cleanup;
    if ((pinnedSource != NULL && !OdIsSourceModeSupported(adapter, pinnedSource)) ||
        (pinnedTarget != NULL && !OdIsTargetModeSupported(adapter, pinnedTarget)) ||
        (pinnedSource != NULL && pinnedTarget != NULL &&
         !OdIsSupportedModePair(adapter, pinnedSource, pinnedTarget))) {
        status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
        goto cleanup;
    }

    sourcePivot = Args->EnumPivotType == D3DKMDT_EPT_VIDPNSOURCE &&
        Args->EnumPivot.VidPnSourceId == OD_SOURCE_ID;
    targetPivot = Args->EnumPivotType == D3DKMDT_EPT_VIDPNTARGET &&
        Args->EnumPivot.VidPnTargetId == OD_CHILD_UID;
    addSource = pinnedSource == NULL && !sourcePivot;
    addTarget = pinnedTarget == NULL && !targetPivot;

    if (addSource) {
        status = vidpn->pfnCreateNewSourceModeSet(Args->hConstrainingVidPn,
            OD_SOURCE_ID, &newSourceSet, &newSourceInterface);
        if (!NT_SUCCESS(status)) goto cleanup;
    }
    if (addTarget) {
        status = vidpn->pfnCreateNewTargetModeSet(Args->hConstrainingVidPn,
            OD_CHILD_UID, &newTargetSet, &newTargetInterface);
        if (!NT_SUCCESS(status)) goto cleanup;
    }

    for (i = 0; i < adapter->device.count; ++i) {
        OD_MODE mode = adapter->device.modes[i];
        BOOLEAN sourceAllowed = TRUE, targetAllowed = TRUE, contains = FALSE;

        if (addSource) {
            if (pinnedTarget != NULL) {
                sourceAllowed = pinnedTarget->VideoSignalInfo.ActiveSize.cx == mode.width &&
                                pinnedTarget->VideoSignalInfo.ActiveSize.cy == mode.height;
            } else if (targetPivot) {
                status = OdTargetSetContainsSize(adapter, targetInterface, targetSet,
                                                  mode.width, mode.height, &contains);
                if (!NT_SUCCESS(status)) goto cleanup;
                sourceAllowed = contains;
            }
            if (sourceAllowed) {
                D3DKMDT_VIDPN_SOURCE_MODE *newMode = NULL;
                status = newSourceInterface->pfnCreateNewModeInfo(newSourceSet, &newMode);
                if (!NT_SUCCESS(status)) {
                    if (newMode != NULL) {
                        newSourceInterface->pfnReleaseModeInfo(newSourceSet, newMode);
                    }
                    goto cleanup;
                }
                OdFillSourceMode(newMode, mode.width, mode.height);
                status = newSourceInterface->pfnAddMode(newSourceSet, newMode);
                if (!NT_SUCCESS(status)) {
                    newSourceInterface->pfnReleaseModeInfo(newSourceSet, newMode);
                    goto cleanup;
                }
            }
        }
        if (addTarget) {
            if (pinnedSource != NULL) {
                targetAllowed = pinnedSource->Format.Graphics.VisibleRegionSize.cx == mode.width &&
                                pinnedSource->Format.Graphics.VisibleRegionSize.cy == mode.height;
            } else if (sourcePivot) {
                status = OdSourceSetContainsSize(adapter, sourceInterface, sourceSet,
                                                  mode.width, mode.height, &contains);
                if (!NT_SUCCESS(status)) goto cleanup;
                targetAllowed = contains;
            }
            if (targetAllowed) {
                D3DKMDT_VIDPN_TARGET_MODE *newMode = NULL;
                status = newTargetInterface->pfnCreateNewModeInfo(newTargetSet, &newMode);
                if (!NT_SUCCESS(status)) {
                    if (newMode != NULL) {
                        newTargetInterface->pfnReleaseModeInfo(newTargetSet, newMode);
                    }
                    goto cleanup;
                }
                OdFillTargetMode(newMode, mode.width, mode.height);
                status = newTargetInterface->pfnAddMode(newTargetSet, newMode);
                if (!NT_SUCCESS(status)) {
                    newTargetInterface->pfnReleaseModeInfo(newTargetSet, newMode);
                    goto cleanup;
                }
            }
        }
    }

    if (addSource) {
        status = vidpn->pfnAssignSourceModeSet(Args->hConstrainingVidPn,
            OD_SOURCE_ID, newSourceSet);
        if (!NT_SUCCESS(status)) goto cleanup;
        newSourceSet = NULL;
    }
    if (addTarget) {
        status = vidpn->pfnAssignTargetModeSet(Args->hConstrainingVidPn,
            OD_CHILD_UID, newTargetSet);
        if (!NT_SUCCESS(status)) goto cleanup;
        newTargetSet = NULL;
    }
    status = STATUS_SUCCESS;

cleanup:
    if (newTargetSet != NULL) {
        cleanupStatus = vidpn->pfnReleaseTargetModeSet(
            Args->hConstrainingVidPn, newTargetSet);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (newSourceSet != NULL) {
        cleanupStatus = vidpn->pfnReleaseSourceModeSet(
            Args->hConstrainingVidPn, newSourceSet);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (pinnedTarget != NULL) {
        cleanupStatus = targetInterface->pfnReleaseModeInfo(targetSet, pinnedTarget);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (pinnedSource != NULL) {
        cleanupStatus = sourceInterface->pfnReleaseModeInfo(sourceSet, pinnedSource);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (targetAcquired) {
        cleanupStatus = vidpn->pfnReleaseTargetModeSet(Args->hConstrainingVidPn, targetSet);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (sourceAcquired) {
        cleanupStatus = vidpn->pfnReleaseSourceModeSet(Args->hConstrainingVidPn, sourceSet);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    if (path != NULL) {
        cleanupStatus = topologyInterface->pfnReleasePathInfo(topology, path);
        if (NT_SUCCESS(status) && !NT_SUCCESS(cleanupStatus)) status = cleanupStatus;
    }
    return status;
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
    const DXGK_VIDPNSOURCEMODESET_INTERFACE *sourceInterface = NULL;
    const DXGK_VIDPNTARGETMODESET_INTERFACE *targetInterface = NULL;
    D3DKMDT_HVIDPNTOPOLOGY topology;
    D3DKMDT_HVIDPNSOURCEMODESET sourceSet;
    D3DKMDT_HVIDPNTARGETMODESET targetSet;
    const D3DKMDT_VIDPN_PRESENT_PATH *path = NULL;
    const D3DKMDT_VIDPN_SOURCE_MODE *sourceMode = NULL;
    const D3DKMDT_VIDPN_TARGET_MODE *targetMode = NULL;
    NTSTATUS status, cleanupStatus;
    SIZE_T pathCount = 0;
    BOOLEAN sourceAcquired = FALSE, targetAcquired = FALSE;
    UINT width, height;

    if (adapter == NULL || Args == NULL || Args->hFunctionalVidPn == NULL ||
        !adapter->started ||
        Args->AffectedVidPnSourceId != OD_SOURCE_ID) return STATUS_INVALID_PARAMETER;
    if (Args->Flags.PathPoweredOff) return OdHideVidPnSource(hAdapter);
    status = adapter->dxgk.DxgkCbQueryVidPnInterface(
        Args->hFunctionalVidPn, OD_VIDPN_INTERFACE_VERSION, &vidpn);
    if (!NT_SUCCESS(status)) return status;
    status = vidpn->pfnGetTopology(Args->hFunctionalVidPn, &topology,
                                   &topologyInterface);
    if (!NT_SUCCESS(status)) return status;
    status = topologyInterface->pfnGetNumPaths(topology, &pathCount);
    if (!NT_SUCCESS(status)) return status;
    if (pathCount == 0) return OdHideVidPnSource(hAdapter);
    if (pathCount != 1) return STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
    status = topologyInterface->pfnAcquireFirstPathInfo(topology, &path);
    if (!NT_SUCCESS(status)) return status;
    if (path == NULL || path->VidPnSourceId != OD_SOURCE_ID ||
        path->VidPnTargetId != OD_CHILD_UID ||
        path->ContentTransformation.Scaling != D3DKMDT_VPPS_IDENTITY ||
        path->ContentTransformation.Rotation != D3DKMDT_VPPR_IDENTITY) {
        status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
        goto cleanup;
    }
    status = vidpn->pfnAcquireSourceModeSet(Args->hFunctionalVidPn,
        OD_SOURCE_ID, &sourceSet, &sourceInterface);
    if (!NT_SUCCESS(status)) goto cleanup;
    sourceAcquired = TRUE;
    status = vidpn->pfnAcquireTargetModeSet(Args->hFunctionalVidPn,
        OD_CHILD_UID, &targetSet, &targetInterface);
    if (!NT_SUCCESS(status)) goto cleanup;
    targetAcquired = TRUE;
    status = sourceInterface->pfnAcquirePinnedModeInfo(sourceSet, &sourceMode);
    if (!NT_SUCCESS(status)) goto cleanup;
    status = targetInterface->pfnAcquirePinnedModeInfo(targetSet, &targetMode);
    if (!NT_SUCCESS(status)) goto cleanup;
    if (sourceMode == NULL || targetMode == NULL ||
        !OdIsSupportedModePair(adapter, sourceMode, targetMode)) {
        status = STATUS_GRAPHICS_VIDPN_MODALITY_NOT_SUPPORTED;
        goto cleanup;
    }
    width = sourceMode->Format.Graphics.VisibleRegionSize.cx;
    height = sourceMode->Format.Graphics.VisibleRegionSize.cy;
    status = OdApplyMode(adapter, width, height);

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
    if (adapter == NULL || Args == NULL || !adapter->started) return STATUS_INVALID_PARAMETER;
    if (Args->VidPnPresentPathInfo.VidPnSourceId != OD_SOURCE_ID ||
        Args->VidPnPresentPathInfo.VidPnTargetId != OD_CHILD_UID ||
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
    UINT i;
    NTSTATUS status = STATUS_SUCCESS;

    if (adapter == NULL || Args == NULL || !adapter->started ||
        Args->VideoPresentTargetId != OD_CHILD_UID ||
        Args->pMonitorSourceModeSetInterface == NULL) return STATUS_INVALID_PARAMETER;
    interface = Args->pMonitorSourceModeSetInterface;
    for (i = 0; i < adapter->device.count; ++i) {
        D3DKMDT_MONITOR_SOURCE_MODE *mode = NULL;
        OD_MODE current = adapter->device.modes[i];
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
        mode->Preference = D3DKMDT_MP_NOTPREFERRED;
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
        Args->SourceId != OD_SOURCE_ID || Args->TargetId != OD_CHILD_UID) {
        return STATUS_INVALID_PARAMETER;
    }
    RtlZeroMemory(&Args->VidPnHWCaps, sizeof(Args->VidPnHWCaps));
    return STATUS_SUCCESS;
}
