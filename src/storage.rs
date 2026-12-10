// SPDX-License-Identifier: GPL-3.0-or-later
// Physical disk identity and health.
//
// Everything here runs without a driver or elevation:
// - model: IOCTL_STORAGE_QUERY_PROPERTY / StorageDeviceProperty
// - temperature: StorageDeviceTemperatureProperty (NVMe reports it)
// - NVMe health and lifetime bytes: the NVMe SMART/Health log page
// - SATA health: IOCTL_STORAGE_PREDICT_FAILURE
//
// SATA temperatures and lifetime counters are not exposed by these APIs, so
// they stay unavailable rather than being guessed.

use std::ffi::c_void;

use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;
use windows::core::PCWSTR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Ok,
    Failing,
    Wear(u8),
}

/// How the drive is built. Used for the icon next to each volume, because
/// drive letters describe volumes and several volumes can share one disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiskKind {
    Nvme,
    Ssd,
    Hdd,
    Sd,
    Usb,
    Removable,
    #[default]
    Other,
}

#[derive(Clone, Debug, Default)]
pub struct PhysicalDisk {
    pub number: u32,
    pub model: String,
    pub kind: DiskKind,
    pub temperature: Option<f32>,
    pub health: Option<Health>,
    pub lifetime_read: Option<u64>,
    pub lifetime_written: Option<u64>,
    pub boot_read: Option<u64>,
    pub boot_written: Option<u64>,
}

pub fn query_all() -> Vec<PhysicalDisk> {
    let mut disks = Vec::new();
    for number in 0..16 {
        let path = format!("\\\\.\\PhysicalDrive{number}");
        let Some(handle) = open(&path) else {
            continue;
        };

        let descriptor = device_descriptor(handle);
        let model = descriptor
            .as_ref()
            .map(|(model, _, _)| model.clone())
            .unwrap_or_default();
        let bus = descriptor
            .as_ref()
            .map_or(BusTypeUnknown, |(_, bus, _)| *bus);
        let removable = descriptor
            .as_ref()
            .is_some_and(|(_, _, removable)| *removable);
        let nvme = bus == BusTypeNvme;
        let kind = classify(bus, removable, || seek_penalty(handle));

        let mut disk = PhysicalDisk {
            number,
            model,
            kind,
            ..Default::default()
        };

        if nvme {
            if let Some((temperature, health, read, written)) = nvme_health(handle) {
                disk.temperature = temperature;
                disk.health = Some(health);
                disk.lifetime_read = read;
                disk.lifetime_written = written;
            }
            if disk.temperature.is_none() {
                disk.temperature = temperature(handle);
            }
        } else {
            disk.temperature = temperature(handle);
            disk.health = predict_health(handle);
        }

        if let Some((read, written)) = disk_performance(handle) {
            disk.boot_read = Some(read);
            disk.boot_written = Some(written);
        }

        // SAFETY: Win32 storage call with a checked buffer and a valid device handle.
        let _ = unsafe { CloseHandle(handle) };
        disks.push(disk);
    }
    disks
}

/// Copy a plain Win32 structure out of a byte buffer after checking the range.
/// The driver fills these buffers; reading by value avoids keeping a reference
/// into a buffer whose layout came from the OS.
fn read_struct<T: Copy>(buffer: &[u8], offset: usize) -> Option<T> {
    let end = offset.checked_add(std::mem::size_of::<T>())?;
    let bytes = buffer.get(offset..end)?;
    // SAFETY: the range is checked, T is Copy and the Win32 structures have no
    // invalid bit patterns that can be produced by a successful IOCTL.
    Some(unsafe { std::ptr::read_unaligned(bytes.as_ptr() as *const T) })
}

pub fn volume_disk_number(letter: char) -> Option<u32> {
    let path = format!("\\\\.\\{letter}:");
    let handle = open(&path)?;
    let mut buffer = [0u8; 1024];
    let mut returned = 0u32;
    // SAFETY: Win32 storage call with a checked buffer and a valid device handle.
    let result = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            None,
            0,
            Some(buffer.as_mut_ptr() as *mut c_void),
            buffer.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    // SAFETY: Win32 storage call with a checked buffer and a valid device handle.
    let _ = unsafe { CloseHandle(handle) };
    result.ok()?;

    let extents: VOLUME_DISK_EXTENTS = read_struct(&buffer, 0)?;
    if extents.NumberOfDiskExtents == 0 {
        None
    } else {
        Some(extents.Extents[0].DiskNumber)
    }
}

fn open(path: &str) -> Option<HANDLE> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: Win32 storage call with a checked buffer and a valid device handle.
    unsafe {
        // Zero access is enough for these queries, and works without elevation.
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()
    }
}

fn query_property(handle: HANDLE, id: STORAGE_PROPERTY_ID, size: usize) -> Option<Vec<u8>> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: id,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut buffer = vec![0u8; size];
    let mut returned = 0u32;
    // SAFETY: Win32 storage call with a checked buffer and a valid device handle.
    let result = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const c_void),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(buffer.as_mut_ptr() as *mut c_void),
            buffer.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    result.ok()?;
    buffer.truncate(returned as usize);
    Some(buffer)
}

fn device_descriptor(handle: HANDLE) -> Option<(String, STORAGE_BUS_TYPE, bool)> {
    let buffer = query_property(handle, StorageDeviceProperty, 1024)?;
    let descriptor: STORAGE_DEVICE_DESCRIPTOR = read_struct(&buffer, 0)?;
    let offset = descriptor.ProductIdOffset as usize;
    let model = if offset > 0 && offset < buffer.len() {
        let bytes = &buffer[offset..];
        let end = bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).trim().to_string()
    } else {
        String::new()
    };
    Some((model, descriptor.BusType, descriptor.RemovableMedia != 0))
}

/// Picks a drive icon. `seek` is only queried when the bus type alone cannot
/// tell a spinning disk from a solid-state one.
fn classify(
    bus: STORAGE_BUS_TYPE,
    removable: bool,
    seek: impl FnOnce() -> Option<bool>,
) -> DiskKind {
    if bus == BusTypeNvme {
        DiskKind::Nvme
    } else if bus == BusTypeSd {
        DiskKind::Sd
    } else if bus == BusTypeMmc {
        DiskKind::Ssd
    } else if bus == BusTypeUsb {
        match seek() {
            Some(true) => DiskKind::Hdd,
            Some(false) if !removable => DiskKind::Ssd,
            _ => DiskKind::Usb,
        }
    } else if removable {
        DiskKind::Removable
    } else {
        match seek() {
            Some(true) => DiskKind::Hdd,
            Some(false) => DiskKind::Ssd,
            None => DiskKind::Other,
        }
    }
}

fn seek_penalty(handle: HANDLE) -> Option<bool> {
    let buffer = query_property(handle, StorageDeviceSeekPenaltyProperty, 64)?;
    let descriptor: DEVICE_SEEK_PENALTY_DESCRIPTOR = read_struct(&buffer, 0)?;
    Some(descriptor.IncursSeekPenalty != 0)
}

fn temperature(handle: HANDLE) -> Option<f32> {
    let buffer = query_property(handle, StorageDeviceTemperatureProperty, 1024)?;
    let descriptor: STORAGE_TEMPERATURE_DATA_DESCRIPTOR = read_struct(&buffer, 0)?;
    if descriptor.InfoCount == 0 {
        return None;
    }
    Some(descriptor.TemperatureInfo[0].Temperature as f32)
}

fn predict_health(handle: HANDLE) -> Option<Health> {
    let mut failure = STORAGE_PREDICT_FAILURE::default();
    let mut returned = 0u32;
    // SAFETY: Win32 storage call with a checked buffer and a valid device handle.
    let result = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_PREDICT_FAILURE,
            None,
            0,
            Some(&mut failure as *mut _ as *mut c_void),
            std::mem::size_of::<STORAGE_PREDICT_FAILURE>() as u32,
            Some(&mut returned),
            None,
        )
    };
    result.ok()?;
    Some(if failure.PredictFailure == 0 {
        Health::Ok
    } else {
        Health::Failing
    })
}

fn disk_performance(handle: HANDLE) -> Option<(u64, u64)> {
    let mut performance = DISK_PERFORMANCE::default();
    let mut returned = 0u32;
    // SAFETY: Win32 storage call with a checked buffer and a valid device handle.
    let result = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_PERFORMANCE,
            None,
            0,
            Some(&mut performance as *mut _ as *mut c_void),
            std::mem::size_of::<DISK_PERFORMANCE>() as u32,
            Some(&mut returned),
            None,
        )
    };
    result.ok()?;
    Some((
        performance.BytesRead.max(0) as u64,
        performance.BytesWritten.max(0) as u64,
    ))
}

type NvmeHealth = (Option<f32>, Health, Option<u64>, Option<u64>);

/// Returns (temperature, health, lifetime read bytes, lifetime written bytes).
fn nvme_health(handle: HANDLE) -> Option<NvmeHealth> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProtocolSpecificProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let protocol = STORAGE_PROTOCOL_SPECIFIC_DATA {
        ProtocolType: ProtocolTypeNvme,
        DataType: NVMeDataTypeLogPage.0 as u32,
        ProtocolDataRequestValue: 2, // SMART / Health Information log
        ProtocolDataRequestSubValue: 0,
        ProtocolDataOffset: std::mem::size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() as u32,
        ProtocolDataLength: 512,
        FixedProtocolReturnData: 0,
        ProtocolDataRequestSubValue2: 0,
        ProtocolDataRequestSubValue3: 0,
        ProtocolDataRequestSubValue4: 0,
    };

    let header = std::mem::offset_of!(STORAGE_PROPERTY_QUERY, AdditionalParameters);
    let length = header + std::mem::size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() + 512;
    let mut buffer = vec![0u8; length];
    // SAFETY: Win32 storage call with a checked buffer and a valid device handle.
    unsafe {
        std::ptr::copy_nonoverlapping(
            &query as *const _ as *const u8,
            buffer.as_mut_ptr(),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>(),
        );
        std::ptr::copy_nonoverlapping(
            &protocol as *const _ as *const u8,
            buffer.as_mut_ptr().add(header),
            std::mem::size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>(),
        );
    }

    let mut returned = 0u32;
    // SAFETY: Win32 storage call with a checked buffer and a valid device handle.
    let result = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(buffer.as_ptr() as *const c_void),
            length as u32,
            Some(buffer.as_mut_ptr() as *mut c_void),
            length as u32,
            Some(&mut returned),
            None,
        )
    };
    result.ok()?;

    let descriptor: STORAGE_PROTOCOL_DATA_DESCRIPTOR = read_struct(&buffer, 0)?;
    let data_offset = descriptor.ProtocolSpecificData.ProtocolDataOffset as usize;
    // ProtocolDataOffset is relative to ProtocolSpecificData, not to the start
    // of the output buffer.
    let start =
        std::mem::offset_of!(STORAGE_PROTOCOL_DATA_DESCRIPTOR, ProtocolSpecificData) + data_offset;
    let data = buffer.get(start..)?;
    parse_nvme_health(data)
}

/// NVMe SMART/Health Information log page, little-endian per the spec.
/// Bytes 0..=63 are: critical warning, 2-byte temperature in kelvin,
/// percentage used, then data units read/written at 32 and 48.
fn parse_nvme_health(data: &[u8]) -> Option<NvmeHealth> {
    if data.len() < 64 {
        return None;
    }
    let critical = data[0];
    let kelvin = u16::from_le_bytes([data[1], data[2]]);
    let used = data[5];
    let read_units = u128::from_le_bytes(data[32..48].try_into().ok()?);
    let written_units = u128::from_le_bytes(data[48..64].try_into().ok()?);

    // The counters are in thousands of 512-byte sectors.
    let read = u64::try_from(read_units.saturating_mul(1000 * 512)).ok();
    let written = u64::try_from(written_units.saturating_mul(1000 * 512)).ok();
    let health = if critical != 0 {
        Health::Failing
    } else {
        Health::Wear(used)
    };
    Some((Some(kelvin as f32 - 273.15), health, read, written))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Storage::FileSystem::{
        BusTypeMmc, BusTypeNvme, BusTypeSata, BusTypeScsi, BusTypeSd, BusTypeUnknown, BusTypeUsb,
    };

    #[test]
    fn bus_types_map_to_the_right_drive_icon() {
        // These buses identify the media directly, so seek data is not queried.
        assert_eq!(
            classify(BusTypeNvme, false, || panic!("seek queried for NVMe")),
            DiskKind::Nvme
        );
        assert_eq!(
            classify(BusTypeSd, true, || panic!("seek queried for SD")),
            DiskKind::Sd
        );
        assert_eq!(
            classify(BusTypeMmc, false, || panic!("seek queried for MMC")),
            DiskKind::Ssd
        );
        assert_eq!(
            classify(BusTypeUnknown, true, || panic!(
                "seek queried for removable"
            )),
            DiskKind::Removable
        );

        // SATA and other fixed buses need the seek-penalty hint.
        assert_eq!(classify(BusTypeSata, false, || Some(true)), DiskKind::Hdd);
        assert_eq!(classify(BusTypeSata, false, || Some(false)), DiskKind::Ssd);
        assert_eq!(classify(BusTypeSata, false, || None), DiskKind::Other);
        assert_eq!(classify(BusTypeScsi, false, || None), DiskKind::Other);
        assert_eq!(
            classify(BusTypeUnknown, false, || Some(true)),
            DiskKind::Hdd
        );
        assert_eq!(
            classify(BusTypeUnknown, false, || Some(false)),
            DiskKind::Ssd
        );

        // USB sticks stay USB, but an external SSD/HDD behind USB is not.
        assert_eq!(classify(BusTypeUsb, true, || Some(false)), DiskKind::Usb);
        assert_eq!(classify(BusTypeUsb, true, || None), DiskKind::Usb);
        assert_eq!(classify(BusTypeUsb, false, || Some(false)), DiskKind::Ssd);
        assert_eq!(classify(BusTypeUsb, true, || Some(true)), DiskKind::Hdd);
    }

    fn smart_log(
        kelvin: u16,
        critical: u8,
        used_percent: u8,
        read_units: u128,
        written_units: u128,
    ) -> Vec<u8> {
        let mut log = vec![0u8; 64];
        log[0] = critical;
        log[1..3].copy_from_slice(&kelvin.to_le_bytes());
        log[5] = used_percent;
        log[32..48].copy_from_slice(&read_units.to_le_bytes());
        log[48..64].copy_from_slice(&written_units.to_le_bytes());
        log
    }

    #[test]
    fn nvme_smart_log_is_parsed_in_the_right_place() {
        let (temperature, health, read, written) =
            parse_nvme_health(&smart_log(313, 0, 7, 1, 3)).unwrap();
        assert!((temperature.unwrap() - 39.85).abs() < 0.01);
        assert_eq!(health, Health::Wear(7));
        // Data units are 1000 sectors of 512 bytes.
        assert_eq!(read, Some(512_000));
        assert_eq!(written, Some(1_536_000));

        let (_, health, read, written) = parse_nvme_health(&smart_log(300, 0, 0, 0, 0)).unwrap();
        assert_eq!(health, Health::Wear(0));
        assert_eq!(read, Some(0));
        assert_eq!(written, Some(0));
    }

    #[test]
    fn nvme_critical_warning_marks_the_drive_as_failing() {
        let (_, health, _, _) = parse_nvme_health(&smart_log(330, 1, 12, 5, 5)).unwrap();
        assert_eq!(health, Health::Failing);
    }

    #[test]
    fn nvme_log_must_be_long_enough() {
        assert!(parse_nvme_health(&[]).is_none());
        assert!(parse_nvme_health(&[0u8; 63]).is_none());
        assert!(parse_nvme_health(&smart_log(300, 0, 0, 0, 0)).is_some());
    }

    #[test]
    fn nvme_counters_that_do_not_fit_in_u64_become_unknown() {
        let (_, _, read, written) =
            parse_nvme_health(&smart_log(300, 0, 0, u128::MAX, u128::MAX)).unwrap();
        assert_eq!(read, None);
        assert_eq!(written, None);
    }
}
