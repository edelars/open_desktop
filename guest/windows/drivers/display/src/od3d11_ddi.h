#ifndef OD3D11_DDI_H
#define OD3D11_DDI_H

#include <windows.h>
#include <winternl.h>
#include <d3d10umddi.h>
#include <dxgiddi.h>
#include "od3d11.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Test-only entry points. This restricted table is not exported as a system
 * adapter and does not advertise a D3D feature level. */
__declspec(dllexport) SIZE_T APIENTRY Od3D11TestCalcPrivateDeviceSize(void);
__declspec(dllexport) HRESULT APIENTRY Od3D11TestCreateDevice(
    D3D10DDIARG_CREATEDEVICE *args, void *context,
    OD3D11_DISPATCH dispatch, uint32_t initial_epoch);

#ifdef __cplusplus
}
#endif
#endif
