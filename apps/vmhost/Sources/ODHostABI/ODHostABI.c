/* VMHost-private C helpers; this target does not link libod_host.a. */
#include "VMHostABI.h"
#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <mach-o/dyld.h>
#include <mach-o/loader.h>
#include <string.h>

static int named(const char value[16], const char *name) {
    char expected[16] = {0};
    size_t length = strlen(name);
    if (length > sizeof(expected)) return 0;
    memcpy(expected, name, length);
    return memcmp(value, expected, sizeof(expected)) == 0;
}

/* `image` is a readable, contiguous mapping starting at the Mach-O header.
 * This parser is also exercised on bounded synthetic buffers by tests. */
int vmhost_copy_catalog_pin_from_image(const uint8_t *image, size_t length, uint8_t out_pin[32]) {
    if (!image || !out_pin || length < sizeof(struct mach_header_64)) return 0;
    struct mach_header_64 header;
    memcpy(&header, image, sizeof(header));
    if (header.magic != MH_MAGIC_64 || header.sizeofcmds > length - sizeof(header) ||
        header.sizeofcmds > 16 * 1024 * 1024) return 0;
    size_t cursor = sizeof(header), end = cursor + header.sizeofcmds;
    size_t pin_offset = 0;
    unsigned int pins = 0, text_segments = 0;
    for (uint32_t i = 0; i < header.ncmds; ++i) {
        if (end - cursor < sizeof(struct load_command)) return 0;
        struct load_command cmd;
        memcpy(&cmd, image + cursor, sizeof(cmd));
        if (cmd.cmdsize < sizeof(cmd) || (cmd.cmdsize & 7) || cmd.cmdsize > end - cursor) return 0;
        if (cmd.cmd == LC_SEGMENT_64) {
            if (cmd.cmdsize < sizeof(struct segment_command_64)) return 0;
            struct segment_command_64 segment;
            memcpy(&segment, image + cursor, sizeof(segment));
            size_t available = cmd.cmdsize - sizeof(segment);
            if (segment.nsects > available / sizeof(struct section_64) ||
                segment.nsects * sizeof(struct section_64) != available) return 0;
            int text = named(segment.segname, "__TEXT");
            if (text && (++text_segments != 1 || segment.fileoff != 0 || segment.vmsize < end)) return 0;
            for (uint32_t j = 0; j < segment.nsects; ++j) {
                struct section_64 section;
                memcpy(&section, image + cursor + sizeof(segment) + j * sizeof(section), sizeof(section));
                if (!named(section.sectname, "__od_catalog")) continue;
                if (++pins != 1 || !text || !named(section.segname, "__TEXT") || section.size != 32 ||
                    section.addr < segment.vmaddr) return 0;
                uint64_t offset = section.addr - segment.vmaddr;
                if (offset > segment.vmsize || 32 > segment.vmsize - offset ||
                    offset > length || 32 > length - offset || offset < end) return 0;
                pin_offset = (size_t)offset;
            }
        }
        cursor += cmd.cmdsize;
    }
    if (cursor != end || text_segments != 1 || pins != 1) return 0;
    memcpy(out_pin, image + pin_offset, 32);
    return 1;
}

int vmhost_copy_catalog_pin(uint8_t out_pin[32]) {
    const struct mach_header *header = _dyld_get_image_header(0);
    if (!header || !out_pin) return 0;
    mach_vm_address_t address = (mach_vm_address_t)(uintptr_t)header;
    mach_vm_address_t region = address;
    mach_vm_size_t size = 0;
    vm_region_basic_info_data_64_t info;
    mach_msg_type_number_t count = VM_REGION_BASIC_INFO_COUNT_64;
    mach_port_t object = MACH_PORT_NULL;
    kern_return_t status = mach_vm_region(mach_task_self(), &region, &size, VM_REGION_BASIC_INFO_64,
                                           (vm_region_info_t)&info, &count, &object);
    if (object != MACH_PORT_NULL) mach_port_deallocate(mach_task_self(), object);
    if (status != KERN_SUCCESS || region > address || address - region >= size ||
        !(info.protection & VM_PROT_READ)) return 0;
    return vmhost_copy_catalog_pin_from_image((const uint8_t *)header, (size_t)(size - (address - region)), out_pin);
}
