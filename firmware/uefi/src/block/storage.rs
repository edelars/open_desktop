//! Publish the NVMe controller (the fixed window or the PCI function, S7-32), its namespace and
//! valid GPT partitions.

use core::{
    ffi::c_void,
    mem::{MaybeUninit, size_of},
    ptr, slice,
};

use crate::{
    bs::{
        event::{EVT_SIGNAL_EXIT_BOOT_SERVICES, Event, TPL_NOTIFY},
        memory::{allocate_pool, free_pool},
    },
    device_path::{DEVICE_PATH_PROTOCOL_GUID, END_PATH_BYTES, memory_mapped_node},
    handoff::Handoff,
    mem::map::MemoryType,
    nvme::driver::{BLOCK_BYTES, Controller, Location, NAMESPACE_ID},
    uefi::{
        guid::Guid,
        status::Status,
        system_table::{BootServices, SystemTable},
        types::Handle,
    },
};

use super::{
    block_io::{BLOCK_IO_PROTOCOL_GUID, Endpoint},
    disk_io::DISK_IO_PROTOCOL_GUID,
    partition_gpt::{Header, SYSTEM_PARTITION, Table, protective_mbr},
};

pub use super::partition_gpt::Partition;

pub const PARTITION_INFO_PROTOCOL_GUID: Guid = Guid {
    data1: 0x8cf2_f62c,
    data2: 0xbc9b,
    data3: 0x4821,
    data4: [0x80, 0x8d, 0xec, 0x9e, 0xc4, 0x21, 0xa1, 0xa0],
};

#[repr(C)]
pub struct PartitionInfo {
    pub revision: u32,
    pub partition_type: u32,
    pub system: u8,
    reserved: [u8; 7],
    pub partition: Partition,
}

/// The longest controller prefix: the memory-mapped node of the fixed window (24 bytes). The PCI
/// prefix `PciRoot(0)/Pci(device,0)` is 12 + 6 bytes; a shorter path leaves zeros after its end
/// node.
const PREFIX_MAX: usize = 24;
const CONTROLLER_PATH: usize = PREFIX_MAX + 4;
const NAMESPACE_PATH: usize = PREFIX_MAX + 16 + 4;
const PARTITION_PATH: usize = PREFIX_MAX + 16 + 42 + 4;
/// ACPI device path node (UEFI 2.11 §10.3.3): HID = EISA ID PNP0A03 (PCI host bridge, the
/// compressed `0x0A0341D0`), UID 0.
const PCI_ROOT_NODE: [u8; 12] = [2, 1, 12, 0, 0xd0, 0x41, 0x03, 0x0a, 0, 0, 0, 0];

struct Pool(*mut c_void, #[cfg(test)] Option<unsafe fn(*mut c_void)>);

impl Pool {
    fn allocate(bytes: usize) -> Result<Self, Status> {
        let mut pointer = ptr::null_mut();
        check(unsafe { allocate_pool(MemoryType::BOOT_SERVICES_DATA, bytes, &mut pointer) })?;
        Ok(Self(
            pointer,
            #[cfg(test)]
            None,
        ))
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        #[cfg(test)]
        if let Some(drop_allocation) = self.1 {
            unsafe { drop_allocation(self.0) };
            return;
        }
        unsafe { free_pool(self.0) };
    }
}

struct NamespaceStorage {
    controller: Controller,
    endpoint: MaybeUninit<Endpoint>,
    controller_path: [u8; CONTROLLER_PATH],
    namespace_path: [u8; NAMESPACE_PATH],
    /// Bytes of `namespace_path` before its end node.
    namespace_nodes: usize,
    controller_handle: Handle,
    namespace_handle: Handle,
}

struct PartitionStorage {
    endpoint: MaybeUninit<Endpoint>,
    info: PartitionInfo,
    path: [u8; PARTITION_PATH],
    handle: Handle,
}

struct Partitions {
    pool: Pool,
    count: usize,
}

impl Partitions {
    fn records(&self) -> impl DoubleEndedIterator<Item = *mut PartitionStorage> + '_ {
        (0..self.count).map(|index| unsafe { self.pool.0.cast::<PartitionStorage>().add(index) })
    }
}

fn check(status: Status) -> Result<(), Status> {
    if status == Status::SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

/// The device path nodes of the controller (UEFI 2.11 §10.3): the memory-mapped node of the fixed
/// window, or `PciRoot(0)/Pci(device,0)` (§10.3.3 ACPI node, §10.3.2.1 PCI node: function, then
/// device) for the PCI function. Returns the nodes and their length.
fn controller_prefix(location: Location) -> ([u8; PREFIX_MAX], usize) {
    let mut prefix = [0; PREFIX_MAX];
    match location {
        Location::Fixed { base, length } => {
            prefix.copy_from_slice(&memory_mapped_node(base, base + length - 1));
            (prefix, PREFIX_MAX)
        }
        Location::Pci { device } => {
            prefix[..12].copy_from_slice(&PCI_ROOT_NODE);
            prefix[12..18].copy_from_slice(&[1, 1, 6, 0, 0, device]);
            (prefix, 18)
        }
    }
}

/// The controller path, the namespace path (with the NVMe namespace node, §10.3.4.21) and the
/// length of the namespace path's nodes before its end node.
fn device_paths(
    location: Location,
    eui: u64,
) -> ([u8; CONTROLLER_PATH], [u8; NAMESPACE_PATH], usize) {
    let (prefix, length) = controller_prefix(location);
    let mut controller = [0; CONTROLLER_PATH];
    controller[..length].copy_from_slice(&prefix[..length]);
    controller[length..length + 4].copy_from_slice(&END_PATH_BYTES);
    let mut namespace = [0; NAMESPACE_PATH];
    namespace[..length].copy_from_slice(&prefix[..length]);
    namespace[length..length + 4].copy_from_slice(&[3, 23, 16, 0]);
    namespace[length + 4..length + 8].copy_from_slice(&NAMESPACE_ID.to_le_bytes());
    namespace[length + 8..length + 16].copy_from_slice(&eui.to_le_bytes());
    let nodes = length + 16;
    namespace[nodes..nodes + 4].copy_from_slice(&END_PATH_BYTES);
    (controller, namespace, nodes)
}

fn partition_path(
    parent: &[u8; NAMESPACE_PATH],
    parent_nodes: usize,
    slot: u32,
    entry: Partition,
) -> [u8; PARTITION_PATH] {
    let mut path = [0; PARTITION_PATH];
    let at = parent_nodes;
    path[..at].copy_from_slice(&parent[..at]);
    path[at..at + 4].copy_from_slice(&[4, 1, 42, 0]);
    path[at + 4..at + 8].copy_from_slice(&slot.to_le_bytes());
    path[at + 8..at + 16].copy_from_slice(&entry.start.to_le_bytes());
    path[at + 16..at + 24].copy_from_slice(&(entry.end - entry.start + 1).to_le_bytes());
    let guid = entry.unique_id;
    path[at + 24..at + 28].copy_from_slice(&guid.data1.to_le_bytes());
    path[at + 28..at + 30].copy_from_slice(&guid.data2.to_le_bytes());
    path[at + 30..at + 32].copy_from_slice(&guid.data3.to_le_bytes());
    path[at + 32..at + 40].copy_from_slice(&guid.data4);
    path[at + 40..at + 42].copy_from_slice(&[2, 2]); // GPT and GUID signature.
    path[at + 42..at + 46].copy_from_slice(&END_PATH_BYTES);
    path
}

fn collect_partitions(
    storage: &NamespaceStorage,
    table: &Table<'_>,
) -> Result<Option<Partitions>, Status> {
    let visible = || {
        table
            .entries()
            .filter(|(_, partition)| partition.exposes_block_io())
    };
    let count = visible().count();
    if count == 0 {
        return Ok(None);
    }
    let bytes = count
        .checked_mul(size_of::<PartitionStorage>())
        .ok_or(Status::OUT_OF_RESOURCES)?;
    let parts = Partitions {
        pool: Pool::allocate(bytes)?,
        count,
    };
    let items = parts.pool.0.cast::<PartitionStorage>();
    for (index, (slot, partition)) in visible().enumerate() {
        let item = unsafe { items.add(index) };
        unsafe {
            item.write(PartitionStorage {
                endpoint: MaybeUninit::uninit(),
                info: PartitionInfo {
                    revision: 0x0001_0000,
                    partition_type: 2,
                    system: u8::from(partition.partition_type == SYSTEM_PARTITION),
                    reserved: [0; 7],
                    partition,
                },
                path: partition_path(
                    &storage.namespace_path,
                    storage.namespace_nodes,
                    slot,
                    partition,
                ),
                handle: ptr::null_mut(),
            });
            Endpoint::init(
                ptr::addr_of_mut!((*item).endpoint).cast(),
                &storage.controller,
                partition.start,
                partition.end - partition.start + 1,
                true,
                storage.controller.namespace().read_only,
            );
        }
    }
    Ok(Some(parts))
}

unsafe fn discover_partitions(
    storage: *mut NamespaceStorage,
) -> Result<Option<Partitions>, Status> {
    let media = unsafe { (*storage).endpoint.assume_init_ref() };
    let last = media.media.last_block;
    let mut block = [0; BLOCK_BYTES];
    match unsafe { media.access_bytes(false, 0, block.len(), block.as_mut_ptr()) } {
        Ok(()) => (),
        Err(Status::NO_MEDIA) => {
            // The endpoint has yet to be published, so there are no external references.
            unsafe {
                (*ptr::addr_of_mut!((*storage).endpoint).cast::<Endpoint>())
                    .media
                    .media_present = 0
            };
            return Ok(None);
        }
        Err(error) => return Err(error),
    }
    if !protective_mbr(&block, last) || last < 2 {
        return Ok(None);
    }
    select_gpt(last, |lba| {
        unsafe {
            media.access_bytes(
                false,
                lba * BLOCK_BYTES as u64,
                block.len(),
                block.as_mut_ptr(),
            )
        }?;
        let Some(header) = Header::parse(&block, lba, last) else {
            return Ok(None);
        };
        let table_pool = Pool::allocate(header.table_bytes)?;
        unsafe {
            media.access_bytes(
                false,
                header.table_lba * BLOCK_BYTES as u64,
                header.table_bytes,
                table_pool.0.cast(),
            )
        }?;
        let array = unsafe { slice::from_raw_parts(table_pool.0.cast(), header.table_bytes) };
        if let Some(table) = header.table(array) {
            let partitions = collect_partitions(unsafe { &*storage }, &table)?;
            #[cfg(target_os = "none")]
            crate::tpm::measure::gpt(&block, array, header.entry_bytes())?;
            return Ok(Some(partitions));
        }
        Ok(None)
    })
    .map(Option::flatten)
}

fn select_gpt<T>(
    last: u64,
    mut decode: impl FnMut(u64) -> Result<Option<T>, Status>,
) -> Result<Option<T>, Status> {
    // The backup location comes from Identify Namespace, independent of the primary header.
    for lba in [1, last] {
        match decode(lba) {
            Ok(Some(table)) => return Ok(Some(table)),
            Ok(None) | Err(Status::DEVICE_ERROR) => (),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

struct EndpointBindings {
    path: *const u8,
    endpoint: *mut Endpoint,
    info: *const PartitionInfo,
}

impl EndpointBindings {
    unsafe fn type_marker(&self) -> *const Guid {
        let kind = unsafe { &(*self.info).partition.partition_type };
        if [
            DEVICE_PATH_PROTOCOL_GUID,
            BLOCK_IO_PROTOCOL_GUID,
            DISK_IO_PROTOCOL_GUID,
            PARTITION_INFO_PROTOCOL_GUID,
        ]
        .contains(kind)
        {
            // That GUID is already present as a live interface on this handle.
            ptr::null()
        } else {
            kind
        }
    }

    unsafe fn install(&self, boot: &BootServices, handle: *mut Handle) -> Result<(), Status> {
        let install = boot
            .install_multiple_protocol_interfaces
            .ok_or(Status::UNSUPPORTED)?;
        let path = self.path.cast::<c_void>();
        let block = unsafe { ptr::addr_of!((*self.endpoint).block).cast::<c_void>() };
        let disk = unsafe { ptr::addr_of!((*self.endpoint).disk).cast::<c_void>() };
        let end = ptr::null::<Guid>();
        check(unsafe {
            if self.info.is_null() {
                install(
                    handle,
                    &DEVICE_PATH_PROTOCOL_GUID as *const Guid,
                    path,
                    &BLOCK_IO_PROTOCOL_GUID as *const Guid,
                    block,
                    &DISK_IO_PROTOCOL_GUID as *const Guid,
                    disk,
                    end,
                )
            } else {
                install(
                    handle,
                    &DEVICE_PATH_PROTOCOL_GUID as *const Guid,
                    path,
                    &BLOCK_IO_PROTOCOL_GUID as *const Guid,
                    block,
                    &DISK_IO_PROTOCOL_GUID as *const Guid,
                    disk,
                    &PARTITION_INFO_PROTOCOL_GUID as *const Guid,
                    self.info.cast::<c_void>(),
                    self.type_marker(),
                    ptr::null::<c_void>(),
                    end,
                )
            }
        })
    }

    unsafe fn uninstall(&self, boot: &BootServices, handle: Handle) -> bool {
        if handle.is_null() {
            return true;
        }
        let Some(uninstall) = boot.uninstall_multiple_protocol_interfaces else {
            return false;
        };
        let path = self.path.cast::<c_void>();
        let block = unsafe { ptr::addr_of!((*self.endpoint).block).cast::<c_void>() };
        let disk = unsafe { ptr::addr_of!((*self.endpoint).disk).cast::<c_void>() };
        let end = ptr::null::<Guid>();
        let status = unsafe {
            if self.info.is_null() {
                uninstall(
                    handle,
                    &DEVICE_PATH_PROTOCOL_GUID as *const Guid,
                    path,
                    &BLOCK_IO_PROTOCOL_GUID as *const Guid,
                    block,
                    &DISK_IO_PROTOCOL_GUID as *const Guid,
                    disk,
                    end,
                )
            } else {
                uninstall(
                    handle,
                    &DEVICE_PATH_PROTOCOL_GUID as *const Guid,
                    path,
                    &BLOCK_IO_PROTOCOL_GUID as *const Guid,
                    block,
                    &DISK_IO_PROTOCOL_GUID as *const Guid,
                    disk,
                    &PARTITION_INFO_PROTOCOL_GUID as *const Guid,
                    self.info.cast::<c_void>(),
                    self.type_marker(),
                    ptr::null::<c_void>(),
                    end,
                )
            }
        };
        status == Status::SUCCESS
    }
}

unsafe fn partition_bindings(partition: *mut PartitionStorage) -> EndpointBindings {
    unsafe {
        EndpointBindings {
            path: ptr::addr_of!((*partition).path).cast(),
            endpoint: ptr::addr_of_mut!((*partition).endpoint).cast(),
            info: ptr::addr_of!((*partition).info),
        }
    }
}

unsafe extern "efiapi" fn exit_boot_services(_: Event, controller: *mut c_void) {
    // The controller has a single BSP owner and submits only synchronous commands.
    unsafe { &*controller.cast::<Controller>() }.quiesce();
}

// Attempt every withdrawal even if an earlier one fails. A false result means that an event or
// interface can still refer to the controller's storage, so its allocations must stay live.
fn withdraw(
    close_event: impl FnOnce() -> bool,
    partitions: impl DoubleEndedIterator<Item = *mut PartitionStorage>,
    mut uninstall_partition: impl FnMut(*mut PartitionStorage) -> bool,
    uninstall_namespace: impl FnOnce() -> bool,
    uninstall_controller: impl FnOnce() -> bool,
) -> bool {
    let mut unbound = close_event();
    for item in partitions.rev() {
        unbound &= uninstall_partition(item);
    }
    unbound &= uninstall_namespace();
    unbound &= uninstall_controller();
    unbound
}

// Keep the adapter local to storage: the production implementation still makes the same EFI
// batch calls, while host tests can observe their fixed-arity semantic equivalent.
trait StorageServices {
    unsafe fn create_event(&self, controller: *mut Controller, event: *mut Event) -> Status;
    unsafe fn close_event(&self, event: Event) -> bool;
    unsafe fn install_controller(
        &self,
        path: *const c_void,
        handle: *mut Handle,
    ) -> Result<(), Status>;
    unsafe fn uninstall_controller(&self, path: *const c_void, handle: Handle) -> bool;
    unsafe fn install_endpoint(
        &self,
        bindings: &EndpointBindings,
        handle: *mut Handle,
    ) -> Result<(), Status>;
    unsafe fn uninstall_endpoint(&self, bindings: &EndpointBindings, handle: Handle) -> bool;
}

struct FirmwareServices<'a>(&'a BootServices);

impl StorageServices for FirmwareServices<'_> {
    unsafe fn create_event(&self, controller: *mut Controller, event: *mut Event) -> Status {
        if self.0.install_multiple_protocol_interfaces.is_none() {
            return Status::UNSUPPORTED;
        }
        unsafe {
            (self.0.create_event)(
                EVT_SIGNAL_EXIT_BOOT_SERVICES,
                TPL_NOTIFY,
                Some(exit_boot_services),
                controller.cast(),
                event,
            )
        }
    }
    unsafe fn close_event(&self, event: Event) -> bool {
        unsafe { (self.0.close_event)(event) == Status::SUCCESS }
    }
    unsafe fn install_controller(
        &self,
        path: *const c_void,
        handle: *mut Handle,
    ) -> Result<(), Status> {
        let install = self
            .0
            .install_multiple_protocol_interfaces
            .ok_or(Status::UNSUPPORTED)?;
        check(unsafe {
            install(
                handle,
                &DEVICE_PATH_PROTOCOL_GUID as *const Guid,
                path,
                ptr::null::<Guid>(),
            )
        })
    }
    unsafe fn uninstall_controller(&self, path: *const c_void, handle: Handle) -> bool {
        handle.is_null()
            || self
                .0
                .uninstall_multiple_protocol_interfaces
                .is_some_and(|uninstall| unsafe {
                    uninstall(
                        handle,
                        &DEVICE_PATH_PROTOCOL_GUID as *const Guid,
                        path,
                        ptr::null::<Guid>(),
                    ) == Status::SUCCESS
                })
    }
    unsafe fn install_endpoint(
        &self,
        bindings: &EndpointBindings,
        handle: *mut Handle,
    ) -> Result<(), Status> {
        unsafe { bindings.install(self.0, handle) }
    }
    unsafe fn uninstall_endpoint(&self, bindings: &EndpointBindings, handle: Handle) -> bool {
        unsafe { bindings.uninstall(self.0, handle) }
    }
}

/// Publish one prepared controller and return whether all references were withdrawn after failure.
/// The caller owns the allocations and decides whether they may be released.
unsafe fn publish_storage(
    services: &impl StorageServices,
    storage: *mut NamespaceStorage,
    partitions: Option<&Partitions>,
) -> (Result<(), Status>, bool) {
    let controller = unsafe { ptr::addr_of_mut!((*storage).controller) };
    let endpoint = unsafe { ptr::addr_of_mut!((*storage).endpoint).cast::<Endpoint>() };
    let namespace = EndpointBindings {
        path: unsafe { ptr::addr_of!((*storage).namespace_path).cast() },
        endpoint,
        info: ptr::null(),
    };
    let path = unsafe { ptr::addr_of!((*storage).controller_path).cast::<c_void>() };
    let mut event = ptr::null_mut();
    let publish = (|| {
        check(unsafe { services.create_event(controller, &mut event) })?;
        unsafe {
            services.install_controller(path, ptr::addr_of_mut!((*storage).controller_handle))
        }?;
        unsafe {
            services.install_endpoint(&namespace, ptr::addr_of_mut!((*storage).namespace_handle))
        }?;
        if let Some(parts) = partitions {
            for item in parts.records() {
                unsafe {
                    services.install_endpoint(
                        &partition_bindings(item),
                        ptr::addr_of_mut!((*item).handle),
                    )
                }?;
            }
        }
        Ok(())
    })();
    let unbound = if publish.is_err() {
        withdraw(
            || event.is_null() || unsafe { services.close_event(event) },
            partitions.iter().flat_map(|parts| parts.records()),
            |item| unsafe {
                services.uninstall_endpoint(&partition_bindings(item), (*item).handle)
            },
            || unsafe { services.uninstall_endpoint(&namespace, (*storage).namespace_handle) },
            || unsafe { services.uninstall_controller(path, (*storage).controller_handle) },
        )
    } else {
        false
    };
    (publish, unbound)
}

// Own both pools across publication: retain both if any callback or protocol remains.
unsafe fn publish_owned(
    services: &impl StorageServices,
    pool: Pool,
    partitions: Option<Partitions>,
    release_controller: impl FnOnce(*mut Controller),
) -> Result<(), Status> {
    let storage = pool.0.cast::<NamespaceStorage>();
    let controller = unsafe { ptr::addr_of_mut!((*storage).controller) };
    let (publish, unbound) = unsafe { publish_storage(services, storage, partitions.as_ref()) };
    if publish.is_err() {
        if unbound {
            release_controller(controller);
            return publish;
        }
        unsafe { &*controller }.quiesce();
    }
    core::mem::forget(pool);
    core::mem::forget(partitions);
    publish
}

/// # Safety
/// Called once during BSP startup with live Boot Services and the board's identity map.
pub unsafe fn install(handoff: &Handoff<'_>, system: *mut SystemTable) -> Status {
    let (_, count) = handoff.device_entries();
    for index in 0..count {
        if let Err(error) = unsafe { install_one(handoff, system, index) } {
            return error;
        }
    }
    Status::SUCCESS
}

unsafe fn install_one(
    handoff: &Handoff<'_>,
    system: *mut SystemTable,
    index: usize,
) -> Result<(), Status> {
    (|| {
        let Some(controller) = (unsafe { Controller::discover(handoff, index) })? else {
            return Ok(());
        };
        let pool = match Pool::allocate(size_of::<NamespaceStorage>()) {
            Ok(pool) => pool,
            Err(error) => {
                unsafe { controller.release() };
                return Err(error);
            }
        };
        let storage = pool.0.cast::<NamespaceStorage>();
        let namespace = controller.namespace();
        let (controller_path, namespace_path, namespace_nodes) =
            device_paths(controller.location(), namespace.eui);
        unsafe {
            storage.write(NamespaceStorage {
                controller,
                endpoint: MaybeUninit::uninit(),
                controller_path,
                namespace_path,
                namespace_nodes,
                controller_handle: ptr::null_mut(),
                namespace_handle: ptr::null_mut(),
            });
        }
        let controller = unsafe { ptr::addr_of!((*storage).controller) };
        let endpoint = unsafe { ptr::addr_of_mut!((*storage).endpoint).cast::<Endpoint>() };
        unsafe {
            Endpoint::init(
                endpoint,
                controller,
                0,
                namespace.sectors,
                false,
                namespace.read_only,
            )
        };
        let partitions = match unsafe { discover_partitions(storage) } {
            Ok(parts) => parts,
            Err(error) => {
                unsafe { controller.read().release() };
                return Err(error);
            }
        };
        let boot = unsafe { &*(*system).boot_services };
        unsafe {
            publish_owned(&FirmwareServices(boot), pool, partitions, |controller| {
                controller.read().release();
            })
        }
    })()
}

#[cfg(test)]
mod tests {
    use super::*;

    use core::{cell::RefCell, mem::ManuallyDrop};

    #[derive(Default)]
    struct FakeServices {
        state: RefCell<FakeState>,
    }

    #[derive(Default)]
    struct FakeState {
        next: usize,
        calls: usize,
        fail_install: Option<usize>,
        fail_create: bool,
        fail_close: bool,
        fail_uninstall: Option<usize>,
        withdrawals: usize,
        events: Vec<(usize, *mut Controller)>,
        // A handle owns all of the GUID/interface pairs of one atomic batch.
        handles: Vec<(usize, Vec<(Guid, *const c_void)>)>,
    }

    impl FakeServices {
        fn install(
            &self,
            handle: *mut Handle,
            pairs: Vec<(Guid, *const c_void)>,
        ) -> Result<(), Status> {
            let mut state = self.state.borrow_mut();
            state.calls += 1;
            if state.fail_install == Some(state.calls) {
                return Err(Status::DEVICE_ERROR);
            }
            state.next += 1;
            let id = state.next;
            unsafe { *handle = ptr::without_provenance_mut(id) };
            state.handles.push((id, pairs));
            Ok(())
        }
        fn uninstall(&self, handle: Handle) -> bool {
            if handle.is_null() {
                return true;
            }
            let mut state = self.state.borrow_mut();
            state.withdrawals += 1;
            if state.fail_uninstall == Some(state.withdrawals) {
                return false;
            }
            let id = handle.addr();
            let index = state
                .handles
                .iter()
                .position(|(key, _)| *key == id)
                .unwrap();
            state.handles.remove(index);
            true
        }
    }

    impl StorageServices for FakeServices {
        unsafe fn create_event(&self, controller: *mut Controller, event: *mut Event) -> Status {
            let mut state = self.state.borrow_mut();
            if state.fail_create {
                return Status::OUT_OF_RESOURCES;
            }
            state.next += 1;
            let id = state.next;
            state.events.push((id, controller));
            unsafe { *event = ptr::without_provenance_mut(id) };
            Status::SUCCESS
        }
        unsafe fn close_event(&self, event: Event) -> bool {
            let mut state = self.state.borrow_mut();
            if state.fail_close {
                return false;
            }
            let i = state
                .events
                .iter()
                .position(|(id, _)| *id == event.addr())
                .unwrap();
            state.events.remove(i);
            true
        }
        unsafe fn install_controller(
            &self,
            path: *const c_void,
            handle: *mut Handle,
        ) -> Result<(), Status> {
            self.install(handle, vec![(DEVICE_PATH_PROTOCOL_GUID, path)])
        }
        unsafe fn uninstall_controller(&self, _: *const c_void, handle: Handle) -> bool {
            self.uninstall(handle)
        }
        unsafe fn install_endpoint(
            &self,
            bindings: &EndpointBindings,
            handle: *mut Handle,
        ) -> Result<(), Status> {
            let mut pairs = vec![
                (DEVICE_PATH_PROTOCOL_GUID, bindings.path.cast()),
                (BLOCK_IO_PROTOCOL_GUID, unsafe {
                    ptr::addr_of!((*bindings.endpoint).block).cast()
                }),
                (DISK_IO_PROTOCOL_GUID, unsafe {
                    ptr::addr_of!((*bindings.endpoint).disk).cast()
                }),
            ];
            if !bindings.info.is_null() {
                pairs.push((PARTITION_INFO_PROTOCOL_GUID, bindings.info.cast()));
                let marker = unsafe { bindings.type_marker() };
                if !marker.is_null() {
                    pairs.push((unsafe { *marker }, ptr::null()));
                }
            }
            self.install(handle, pairs)
        }
        unsafe fn uninstall_endpoint(&self, _: &EndpointBindings, handle: Handle) -> bool {
            self.uninstall(handle)
        }
    }

    struct Prepared {
        // Stable addresses even if the fixture itself moves.
        registers: Box<[u32; 16]>,
        storage: Box<NamespaceStorage>,
        partition: Box<PartitionStorage>,
    }

    impl Prepared {
        fn new(device: u8) -> Self {
            let mut registers = Box::new([0; 16]);
            let controller =
                Controller::test_inert(&mut registers, Location::Pci { device }, u64::from(device));
            let (controller_path, namespace_path, namespace_nodes) =
                device_paths(controller.location(), controller.namespace().eui);
            let mut storage = Box::new(NamespaceStorage {
                controller,
                endpoint: MaybeUninit::uninit(),
                controller_path,
                namespace_path,
                namespace_nodes,
                controller_handle: ptr::null_mut(),
                namespace_handle: ptr::null_mut(),
            });
            let controller = ptr::addr_of!(storage.controller);
            unsafe {
                Endpoint::init(
                    storage.endpoint.as_mut_ptr(),
                    controller,
                    0,
                    8192,
                    false,
                    false,
                )
            };
            let part = partition();
            let mut partition = Box::new(PartitionStorage {
                endpoint: MaybeUninit::uninit(),
                info: PartitionInfo {
                    revision: 0x10000,
                    partition_type: 2,
                    system: 0,
                    reserved: [0; 7],
                    partition: part,
                },
                path: partition_path(&storage.namespace_path, namespace_nodes, 1, part),
                handle: ptr::null_mut(),
            });
            unsafe {
                Endpoint::init(
                    partition.endpoint.as_mut_ptr(),
                    controller,
                    part.start,
                    part.end - part.start + 1,
                    true,
                    false,
                )
            };
            Self {
                registers,
                storage,
                partition,
            }
        }
        fn publish(&mut self, services: &FakeServices) -> (Result<(), Status>, bool) {
            // Pool is borrowed here, so its firmware allocator destructor must not run.
            let parts = ManuallyDrop::new(Partitions {
                pool: Pool((&mut *self.partition as *mut PartitionStorage).cast(), None),
                count: 1,
            });
            unsafe { publish_storage(services, &mut *self.storage, Some(&parts)) }
        }
    }

    std::thread_local! {
        static FREED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    }

    unsafe fn drop_test_box<T>(pointer: *mut c_void) {
        FREED.with(|freed| freed.borrow_mut().push(pointer.addr()));
        unsafe { drop(Box::from_raw(pointer.cast::<T>())) };
    }

    fn owned_box<T>(value: Box<T>) -> Pool {
        Pool(Box::into_raw(value).cast(), Some(drop_test_box::<T>))
    }

    #[test]
    fn owned_pools_follow_publication_rollback_lifetimes() {
        // The fourth install fails after the first partition has been published.
        // Exercise each surviving kind of reference, including a partition endpoint.
        for failure in [0, 1, 2, 3, 4] {
            FREED.with(|freed| freed.borrow_mut().clear());
            let services = FakeServices::default();
            let mut earlier = Vec::new();
            for device in [4, 8] {
                let mut prepared = Prepared::new(device);
                assert_eq!(prepared.publish(&services).0, Ok(()));
                earlier.push(prepared);
            }
            let Prepared {
                registers,
                storage,
                partition,
            } = Prepared::new(9);
            let controller = ptr::addr_of!(storage.controller);
            let part = partition.info.partition;
            let second = PartitionStorage {
                endpoint: MaybeUninit::uninit(),
                info: PartitionInfo {
                    revision: 0x10000,
                    partition_type: 2,
                    system: 0,
                    reserved: [0; 7],
                    partition: part,
                },
                path: partition_path(&storage.namespace_path, storage.namespace_nodes, 2, part),
                handle: ptr::null_mut(),
            };
            let pool = owned_box(storage);
            let parts = Partitions {
                pool: owned_box(Box::new([*partition, second])),
                count: 2,
            };
            let storage_ptr = pool.0;
            let parts_ptr = parts.pool.0;
            let storage_addr = storage_ptr.addr();
            let parts_addr = parts_ptr.addr();
            for item in parts.records() {
                unsafe {
                    Endpoint::init(
                        (*item).endpoint.as_mut_ptr(),
                        controller,
                        part.start,
                        part.end - part.start + 1,
                        true,
                        false,
                    )
                };
            }
            let earlier_handles = services.state.borrow().handles.clone();
            let earlier_events = services.state.borrow().events.clone();
            {
                let mut state = services.state.borrow_mut();
                state.fail_install = Some(10);
                state.fail_close = failure == 1;
                state.fail_uninstall = match failure {
                    2 => Some(1),
                    3 => Some(2),
                    4 => Some(3),
                    _ => None,
                };
            }
            let released = RefCell::new(0);
            let result = unsafe {
                publish_owned(&services, pool, Some(parts), |controller| {
                    *released.borrow_mut() += 1;
                    (&*controller).quiesce();
                })
            };
            assert_eq!(result, Err(Status::DEVICE_ERROR));
            assert_eq!(*released.borrow(), usize::from(failure == 0));
            assert_eq!(registers[0x14 / 4], 0);
            let state = services.state.borrow();
            assert_eq!(state.withdrawals, 3);
            assert_eq!(state.handles.len(), 6 + usize::from(failure >= 2));
            assert_eq!(state.events.len(), 2 + usize::from(failure == 1));
            assert_eq!(&state.handles[..6], &earlier_handles);
            assert_eq!(&state.events[..2], &earlier_events);
            FREED.with(|freed| {
                let freed = freed.borrow();
                assert_eq!(
                    freed.iter().filter(|&&p| p == storage_addr).count(),
                    usize::from(failure == 0)
                );
                assert_eq!(
                    freed.iter().filter(|&&p| p == parts_addr).count(),
                    usize::from(failure == 0)
                );
            });
            if failure != 0 {
                // Every surviving interface and callback must point into a live owned pool.
                for (_, pairs) in &state.handles[6..] {
                    for (guid, pointer) in pairs {
                        if !pointer.is_null() {
                            let address = pointer.addr();
                            assert!(
                                (storage_addr..storage_addr + size_of::<NamespaceStorage>())
                                    .contains(&address)
                                    || (parts_addr
                                        ..parts_addr + size_of::<[PartitionStorage; 2]>())
                                        .contains(&address)
                            );
                            if *guid == BLOCK_IO_PROTOCOL_GUID {
                                let block =
                                    unsafe { &*pointer.cast::<super::super::block_io::BlockIo>() };
                                let media = block.media.addr();
                                assert!(
                                    (storage_addr..storage_addr + size_of::<NamespaceStorage>())
                                        .contains(&media)
                                        || (parts_addr
                                            ..parts_addr + size_of::<[PartitionStorage; 2]>())
                                            .contains(&media)
                                );
                                assert_eq!(
                                    unsafe { (*block.media).block_size },
                                    BLOCK_BYTES as u32
                                );
                            }
                        }
                    }
                }
                if failure == 1 {
                    assert_eq!(state.events[2].1, controller.cast_mut());
                }
                drop(state);
                // Simulate the firmware references disappearing before fixture cleanup.
                services.state.borrow_mut().handles.truncate(6);
                services.state.borrow_mut().events.truncate(2);
                drop(Pool(storage_ptr, Some(drop_test_box::<NamespaceStorage>)));
                drop(Pool(
                    parts_ptr,
                    Some(drop_test_box::<[PartitionStorage; 2]>),
                ));
                FREED.with(|freed| {
                    let freed = freed.borrow();
                    assert_eq!(freed.iter().filter(|&&p| p == storage_addr).count(), 1);
                    assert_eq!(freed.iter().filter(|&&p| p == parts_addr).count(), 1);
                });
            } else {
                drop(state);
            }
            let mut state = services.state.borrow_mut();
            state.handles.clear();
            state.events.clear();
        }
    }

    #[test]
    fn three_prepared_controllers_publish_distinct_bindings_and_quiesce_on_ebs() {
        let services = FakeServices::default();
        let mut devices: Vec<_> = [4, 8, 9].into_iter().map(Prepared::new).collect();
        for device in &mut devices {
            assert_eq!(device.publish(&services).0, Ok(()));
        }
        let state = services.state.borrow();
        assert_eq!(state.handles.len(), 9);
        assert_eq!(state.events.len(), 3);
        for (i, device) in devices.iter().enumerate() {
            let handles = &state.handles[i * 3..i * 3 + 3];
            assert_eq!(
                handles.iter().map(|(_, p)| p.len()).collect::<Vec<_>>(),
                [1, 3, 5]
            );
            assert_eq!(
                handles[0].1[0].1,
                device.storage.controller_path.as_ptr().cast()
            );
            assert_eq!(
                handles[1].1[0].1,
                device.storage.namespace_path.as_ptr().cast()
            );
            assert_eq!(handles[2].1[0].1, device.partition.path.as_ptr().cast());
            assert_eq!(handles[1].1[1].0, BLOCK_IO_PROTOCOL_GUID);
            assert_eq!(handles[2].1[3].0, PARTITION_INFO_PROTOCOL_GUID);
            assert_eq!(
                state.events[i].1,
                ptr::addr_of!(device.storage.controller).cast_mut()
            );
            unsafe {
                exit_boot_services(
                    ptr::without_provenance_mut(state.events[i].0),
                    state.events[i].1.cast(),
                )
            };
            assert_eq!(device.registers[0x14 / 4], 0);
        }
        assert_ne!(
            devices[0].storage.controller_path,
            devices[1].storage.controller_path
        );
        assert_ne!(
            devices[1].storage.namespace_path,
            devices[2].storage.namespace_path
        );
        assert_ne!(devices[0].partition.path, devices[2].partition.path);
    }

    #[test]
    fn third_publication_failure_withdraws_only_that_controller_and_attempts_all_handles() {
        for failure in [None, Some(1), Some(2)] {
            let services = FakeServices::default();
            let mut devices: Vec<_> = [4, 8, 9].into_iter().map(Prepared::new).collect();
            assert_eq!(devices[0].publish(&services).0, Ok(()));
            assert_eq!(devices[1].publish(&services).0, Ok(()));
            let (earlier_handles, earlier_events) = {
                let mut s = services.state.borrow_mut();
                let snapshot = (s.handles.clone(), s.events.clone());
                s.fail_install = Some(9);
                s.fail_uninstall = failure;
                snapshot
            };
            let (result, unbound) = devices[2].publish(&services);
            assert_eq!(result, Err(Status::DEVICE_ERROR));
            assert_eq!(unbound, failure.is_none());
            let s = services.state.borrow();
            assert_eq!(s.withdrawals, 2);
            assert_eq!(s.handles.len(), 6 + usize::from(failure.is_some()));
            assert_eq!(&s.handles[..6], &earlier_handles);
            assert_eq!(s.events, earlier_events);
            if let Some(withdrawal) = failure {
                let remaining = if withdrawal == 1 {
                    devices[2].storage.namespace_handle
                } else {
                    devices[2].storage.controller_handle
                };
                assert_eq!(s.handles[6].0, remaining.addr());
            }
        }
        let services = FakeServices::default();
        services.state.borrow_mut().fail_create = true;
        assert_eq!(
            Prepared::new(4).publish(&services),
            (Err(Status::OUT_OF_RESOURCES), true)
        );
        let services = FakeServices::default();
        {
            let mut s = services.state.borrow_mut();
            s.fail_install = Some(3);
            s.fail_close = true;
        }
        assert_eq!(
            Prepared::new(4).publish(&services),
            (Err(Status::DEVICE_ERROR), false)
        );
        let s = services.state.borrow();
        assert_eq!(s.withdrawals, 2);
        assert_eq!(s.events.len(), 1);
    }

    #[test]
    fn withdrawal_runs_in_reverse_order_and_reports_every_failure() {
        use core::cell::RefCell;

        // These stand for opaque records: the withdrawal helper only forwards their addresses.
        let mut records = [0u8; 3];
        let pointers: Vec<*mut PartitionStorage> = records
            .iter_mut()
            .map(|record| (record as *mut u8).cast())
            .collect();
        for failure in 0..=6 {
            let calls = RefCell::new(Vec::new());
            let call = |number| {
                calls.borrow_mut().push(number);
                number != failure
            };
            let unbound = withdraw(
                || call(1),
                pointers.iter().copied(),
                |pointer| {
                    let index = pointers.iter().position(|item| *item == pointer).unwrap();
                    call(4 - index)
                },
                || call(5),
                || call(6),
            );
            assert_eq!(*calls.borrow(), [1, 2, 3, 4, 5, 6]);
            assert_eq!(unbound, failure == 0);
        }
    }

    #[test]
    fn three_fixed_and_pci_controllers_have_distinct_paths() {
        let fixed = [0xfc00_1000, 0xfc04_0000, 0xfc04_4000];
        let mut paths = Vec::new();
        for base in fixed {
            let (controller, namespace, _) = device_paths(
                Location::Fixed {
                    base,
                    length: 0x2000,
                },
                0,
            );
            assert_eq!(&controller[8..16], &base.to_le_bytes());
            paths.push((controller, namespace));
        }
        for device in [4, 8, 9] {
            let (controller, namespace, _) = device_paths(Location::Pci { device }, 0);
            paths.push((controller, namespace));
        }
        for i in 0..paths.len() {
            for j in i + 1..paths.len() {
                assert_ne!(paths[i].0, paths[j].0);
                assert_ne!(paths[i].1, paths[j].1);
            }
        }
    }

    /// S7-32: the PCI controller's paths, byte by byte from UEFI 2.11 §10.3: ACPI node (type 2,
    /// subtype 1, length 12, HID 0x0A0341D0 = PNP0A03, UID 0), PCI node (type 1, subtype 1, length
    /// 6, function 0, device 4), NVMe namespace node (type 3, subtype 23, length 16, NSID 1, EUI-64),
    /// end node (type 0x7F, subtype 0xFF, length 4).
    #[test]
    fn the_pci_controller_paths_are_pci_root_pci_and_the_namespace_node() {
        let eui = 0x0102_0304_0506_0708u64;
        let (controller, namespace, nodes) = device_paths(Location::Pci { device: 4 }, eui);
        let root_and_pci = [
            0x02, 0x01, 0x0c, 0x00, 0xd0, 0x41, 0x03, 0x0a, 0x00, 0x00, 0x00,
            0x00, // PciRoot(0)
            0x01, 0x01, 0x06, 0x00, 0x00, 0x04, // Pci(4,0)
        ];
        let end = [0x7f, 0xff, 0x04, 0x00];
        assert_eq!(&controller[..18], &root_and_pci);
        assert_eq!(&controller[18..22], &end);
        assert!(controller[22..].iter().all(|byte| *byte == 0));
        assert_eq!(nodes, 34);
        assert_eq!(&namespace[..18], &root_and_pci);
        assert_eq!(
            &namespace[18..34],
            &[0x03, 0x17, 0x10, 0x00, 1, 0, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1]
        );
        assert_eq!(&namespace[34..38], &end);
    }

    /// A partition with a known GUID for the path tests.
    fn partition() -> Partition {
        let zero = Guid {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        Partition {
            partition_type: zero,
            unique_id: Guid {
                data1: 0x0011_2233,
                data2: 0x4455,
                data3: 0x6677,
                data4: [0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff],
            },
            start: 2048,
            end: 4095,
            attributes: 0,
            name: [0; 36],
        }
    }

    /// The Hard Drive node (UEFI 2.11 §10.3.5.1): type 4, subtype 1, length 42, partition number,
    /// start LBA, size in LBAs, the GUID in its mixed-endian byte order, format 2 (GPT), signature
    /// type 2 (GUID).
    fn hard_drive_node(slot: u32) -> Vec<u8> {
        let mut node = vec![4, 1, 42, 0];
        node.extend_from_slice(&slot.to_le_bytes());
        node.extend_from_slice(&2048u64.to_le_bytes());
        node.extend_from_slice(&2048u64.to_le_bytes());
        node.extend_from_slice(&[
            0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ]);
        node.extend_from_slice(&[2, 2]);
        node
    }

    /// The fixed window keeps its memory-mapped node (type 1, subtype 3, length 24, memory type
    /// 11, start 0xFC001000, end 0xFC002FFF) and the old layout of the partition path.
    #[test]
    fn the_fixed_controller_paths_keep_the_memory_mapped_node() {
        let (controller, namespace, nodes) = device_paths(
            Location::Fixed {
                base: crate::nvme::driver::REGISTERS_BASE,
                length: crate::nvme::driver::REGISTERS_BYTES,
            },
            0,
        );
        let mut mmio = vec![0x01, 0x03, 0x18, 0x00, 11, 0, 0, 0];
        mmio.extend_from_slice(&0xfc00_1000u64.to_le_bytes());
        mmio.extend_from_slice(&0xfc00_2fffu64.to_le_bytes());
        assert_eq!(&controller[..24], &mmio[..]);
        assert_eq!(&controller[24..], &[0x7f, 0xff, 0x04, 0x00]);
        assert_eq!(nodes, 40);
        assert_eq!(&namespace[..24], &mmio[..]);
        assert_eq!(&namespace[40..], &[0x7f, 0xff, 0x04, 0x00]);
        let path = partition_path(&namespace, nodes, 3, partition());
        assert_eq!(&path[..40], &namespace[..40]);
        assert_eq!(&path[40..82], &hard_drive_node(3)[..]);
        assert_eq!(&path[82..], &[0x7f, 0xff, 0x04, 0x00]);
    }

    /// Behind the PCI prefix (18 bytes) and the namespace node the Hard Drive node starts at 34
    /// and the end node at 76; the rest of the fixed-size buffer stays zero.
    #[test]
    fn the_pci_partition_path_follows_the_shorter_prefix() {
        let (_, namespace, nodes) = device_paths(Location::Pci { device: 4 }, 7);
        let path = partition_path(&namespace, nodes, 1, partition());
        assert_eq!(&path[..34], &namespace[..34]);
        assert_eq!(&path[34..76], &hard_drive_node(1)[..]);
        assert_eq!(&path[76..80], &[0x7f, 0xff, 0x04, 0x00]);
        assert!(path[80..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn failed_primary_sector_reads_try_the_backup_but_transport_timeouts_are_reported() {
        assert_eq!(
            select_gpt(255, |lba| match lba {
                1 => Err(Status::DEVICE_ERROR),
                255 => Ok(Some(255)),
                _ => unreachable!(),
            }),
            Ok(Some(255))
        );
        assert_eq!(
            select_gpt(255, |lba| {
                assert_eq!(lba, 1);
                Err::<Option<()>, _>(Status::TIMEOUT)
            }),
            Err(Status::TIMEOUT)
        );
        assert_eq!(
            select_gpt(255, |lba| {
                assert_eq!(lba, 1);
                Ok(Some(None::<()>))
            }),
            Ok(Some(None))
        );
    }
}
