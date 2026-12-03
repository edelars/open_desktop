#include "open_desktop/product_session_abi_v1.h"
#include "open_desktop/tools_media_abi_v1.h"
#include <assert.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>
_Static_assert(sizeof(od_product_session_config_v1)==40, "config size");
_Static_assert(_Alignof(od_product_session_config_v1)==8, "config alignment");
_Static_assert(offsetof(od_product_session_config_v1, reserved0)==32, "config offset");
_Static_assert(sizeof(od_product_session_quantum_result_v1)==24, "result size");
_Static_assert(offsetof(od_product_session_quantum_result_v1, virtual_ns)==16, "result offset");
static void put(unsigned char *p, unsigned long long v, unsigned n) { for(unsigned i=0;i<n;i++) p[i]=(unsigned char)(v>>(8*i)); }
int main(int argc, char **argv) {
    assert(argc == 3 || argc == 4);
    assert(od_product_session_abi_version()==OD_PRODUCT_SESSION_ABI_VERSION_V1);
    assert(od_product_session_abi_capabilities_v1()==3);
    FILE *m=fopen(argv[2],"rb"); assert(m);
    od_tools_media_metadata_v1 metadata; assert(fread(&metadata,1,sizeof(metadata),m)==sizeof(metadata)); fclose(m);
    int fd=open(argv[1],O_RDONLY); assert(fd>=0);
    uint64_t media=0, session=0;
    assert(od_tools_media_prepare_v1(fd,&metadata,&media)==0); close(fd); assert(media);
    unsigned char *rom=calloc(1,4194304); assert(rom);
    od_product_session_config_v1 config={40,0,1,1,128*1024*1024,0,0};
    uint64_t saved=media;
    config.reserved0=1; session=99;
    assert(od_product_session_create_v1(&config,rom,4194304,&media,&session)==OD_PRODUCT_SESSION_INVALID_ARGUMENT_V1);
    assert(media==saved && session==0); config.reserved0=0;
    assert(od_product_session_create_v1(&config,rom,4194304,&media,&session)==OD_PRODUCT_SESSION_INVALID_FIRMWARE_V1);
    assert(media==saved && session==0);
    const char magic[8]={'O','D','F','W','I','M','G','1'}; for(int i=0;i<8;i++) rom[i]=(unsigned char)magic[i];
    put(rom+8,1,4); put(rom+12,64,4); put(rom+16,4194304,8); put(rom+24,0x200000,8); put(rom+32,64,8); put(rom+40,1,2); put(rom+42,17,2);
    rom[64]=0x90; rom[65]=0xf4;
    unsigned crc=~0u; for(size_t i=0;i<4194304;i++) {crc^=rom[i]; for(unsigned b=0;b<8;b++) crc=(crc>>1)^(0xedb88320u & (0u-(crc&1u)));} put(rom+48,~crc,4);
    assert(od_product_session_create_v1(&config,rom,4194304,&media,&session)==0);
    assert(media==0 && session!=0); assert(od_tools_media_release_v1(saved)==OD_TOOLS_MEDIA_INVALID_HANDLE_V1);
    fd=open(argv[1],O_RDONLY); assert(fd>=0);
    uint64_t second_media=0, refused_session=99;
    assert(od_tools_media_prepare_v1(fd,&metadata,&second_media)==0); close(fd); assert(second_media);
    uint64_t second_saved=second_media;
    assert(od_product_session_create_v1(&config,rom,4194304,&second_media,&refused_session)==OD_PRODUCT_SESSION_BUSY_V1);
    assert(second_media==second_saved && refused_session==0);
    assert(od_tools_media_release_v1(second_media)==0);
    od_product_session_quantum_result_v1 result={24,0,0,0};
    od_product_session_quantum_result_v1 before=result;
    assert(od_product_session_run_quantum_v1(session,0,&result)==OD_PRODUCT_SESSION_INVALID_ARGUMENT_V1);
    assert(memcmp(&result,&before,sizeof(result))==0);
    assert(od_product_session_run_quantum_v1(0,1,&result)==OD_PRODUCT_SESSION_INVALID_HANDLE_V1);
    assert(memcmp(&result,&before,sizeof(result))==0);
    assert(od_product_session_run_quantum_v1(session,1,&result)==0 && result.outcome==1 && result.instructions_retired==1);
    assert(od_product_session_run_quantum_v1(session,1,&result)==0 && result.outcome==3);
    assert(od_product_session_destroy_v1(session)==0); assert(od_product_session_destroy_v1(session)==3);
    /* Real executor error on unmapped port, with a newly attached tools disk. */
    const unsigned char failing_code[]={0xfa,0xb0,1,0x66,0xba,0x34,0x12,0xee,0xf4};
    memcpy(rom+64,failing_code,sizeof(failing_code)); put(rom+48,0,4);
    crc=~0u; for(size_t i=0;i<4194304;i++) {crc^=rom[i]; for(unsigned b=0;b<8;b++) crc=(crc>>1)^(0xedb88320u & (0u-(crc&1u)));} put(rom+48,~crc,4);
    fd=open(argv[1],O_RDONLY); assert(fd>=0); media=0;
    assert(od_tools_media_prepare_v1(fd,&metadata,&media)==0); close(fd); assert(media);
    saved=media; session=0;
    assert(od_product_session_create_v1(&config,rom,4194304,&media,&session)==0);
    assert(media==0 && session!=0);
    assert(od_tools_media_release_v1(saved)==OD_TOOLS_MEDIA_INVALID_HANDLE_V1);
    for (unsigned i=0;i<3;i++) {
        assert(od_product_session_run_quantum_v1(session,1,&result)==0);
        assert(result.outcome==OD_PRODUCT_SESSION_QUANTUM_BUDGET_EXHAUSTED_V1 && result.instructions_retired==1);
    }
    result=(od_product_session_quantum_result_v1){24,0xaabbccdd,0x1122334455667788ULL,0x8877665544332211ULL}; before=result;
    assert(od_product_session_run_quantum_v1(session,16,&result)==OD_PRODUCT_SESSION_MACHINE_ERROR_V1);
    assert(memcmp(&result,&before,sizeof(result))==0);
    assert(od_product_session_run_quantum_v1(session,16,&result)==OD_PRODUCT_SESSION_INVALID_STATE_V1);
    assert(memcmp(&result,&before,sizeof(result))==0);
    assert(od_product_session_request_stop_v1(session)==0);
    assert(od_product_session_run_quantum_v1(session,16,&result)==OD_PRODUCT_SESSION_INVALID_STATE_V1);
    assert(memcmp(&result,&before,sizeof(result))==0);
    uint64_t failed_session=session;
    assert(od_product_session_destroy_v1(session)==0);
    assert(od_product_session_run_quantum_v1(failed_session,16,&result)==OD_PRODUCT_SESSION_INVALID_HANDLE_V1);
    assert(memcmp(&result,&before,sizeof(result))==0);
    assert(od_product_session_request_stop_v1(failed_session)==OD_PRODUCT_SESSION_INVALID_HANDLE_V1);
    assert(od_product_session_destroy_v1(failed_session)==OD_PRODUCT_SESSION_INVALID_HANDLE_V1);
    session=0;
    assert(od_product_session_create_v1(&config,rom,4194304,&media,&session)==0);
    assert(session!=0 && session!=failed_session && media==0);
    assert(od_product_session_request_stop_v1(session)==0);
    assert(od_product_session_destroy_v1(session)==0);
    if (argc == 4) {
        FILE *real_rom = fopen(argv[3], "rb"); assert(real_rom);
        assert(fread(rom, 1, 4194304, real_rom) == 4194304); assert(fgetc(real_rom) == EOF); fclose(real_rom);
        session = 0; media = 0;
        assert(od_product_session_create_v1(&config, rom, 4194304, &media, &session) == 0);
        assert(session != 0 && media == 0);
        assert(od_product_session_destroy_v1(session) == 0);
    }
    free(rom); return 0;
}
