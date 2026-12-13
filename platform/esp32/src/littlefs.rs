use super::esp::FlashPartition;
use alloc::{vec, vec::Vec};
use littlefs_rust::{BlockDevice, Error as FsError, Filesystem, FilesystemOptions};
use mcrs_repeater::platform::{Storage, storage::Error};

const MAX_KEY_LEN: usize = 64;
const TEMP_PATH: &str = ".pending";

pub struct LittleFsStorage {
    device: FlashPartition,
    max_file_size: usize,
}

fn options() -> FilesystemOptions {
    FilesystemOptions {
        read_size: 1,
        prog_size: 4,
        cache_size: 256,
        lookahead_size: 8,
        block_cycles: Some(500),
        ..FilesystemOptions::default()
    }
}

// Only MCFS conversions use the split layout. Keep the original record in
// blocks 0..2, a permanent layout selector in block 2, and LittleFS in 3..end.
// Existing full-partition LittleFS volumes and blank installs stay unchanged.
const STAGING: &[u8; 16] = b"MCRS:MCFS:STAGE1";
const COMMITTED: &[u8; 16] = b"MCRS:LFS3:READY1";

// Block 2 can contain arbitrary file bytes on a full-size filesystem.
// Never reinterpret a mountable volume as a migration.
fn full_volume(device: &FlashPartition) -> Result<bool, Error> {
    match Filesystem::mount_device_with_options(device, options()) {
        Ok(_) => Ok(true),
        Err(FsError::Corrupt) => Ok(false),
        Err(error) => Err(map_error(error)),
    }
}

fn marker(device: &FlashPartition) -> Result<[u8; 32], Error> {
    let mut bytes = [0; 32];
    device.read(2, 0, &mut bytes).map_err(map_error)?;
    Ok(bytes)
}

fn committed(bytes: &[u8; 32]) -> bool {
    &bytes[..16] == STAGING && &bytes[16..] == COMMITTED
}

// NOR programming may stop with only a subset of the requested bits cleared.
// Never erase the selector to finish a torn write.
fn can_finish(current: &[u8], expected: &[u8; 16]) -> bool {
    current.iter().zip(expected).all(|(&a, &b)| a & b == b)
}

impl LittleFsStorage {
    pub fn new_read_only(device: FlashPartition, max_file_size: usize) -> Result<Self, Error> {
        let device = if committed(&marker(&device)?) && !full_volume(&device)? {
            device.after_blocks(3)?
        } else {
            device
        };
        Filesystem::mount_device_with_options(&device, options()).map_err(map_error)?;
        Ok(Self {
            device,
            max_file_size,
        })
    }

    pub fn new(mut device: FlashPartition, max_file_size: usize) -> Result<Self, Error> {
        let state = marker(&device)?;
        if committed(&state) && !full_volume(&device)? {
            // Never fall back to MCFS, even if the new filesystem is damaged
            // or power failed while retiring the original.
            let mut storage = Self {
                device: device.after_blocks(3)?,
                max_file_size,
            };
            Filesystem::mount_device_mut_with_options(storage.device, options())
                .map_err(map_error)?;
            // A committed conversion always has app.conf. Its absence is not first boot.
            storage.read("app.conf", &mut vec![0; max_file_size])?;
            return Ok(storage);
        }
        let mut header = [0; 12];
        device.read(0, 0, &mut header).map_err(map_error)?;
        if &header[..4] == b"MCFS" && !full_volume(&device)? {
            return Self::migrate(device, max_file_size, &header, state);
        }
        match Filesystem::mount_device_with_options(&device, options()) {
            Ok(_) => {}
            Err(FsError::Corrupt) if is_erased(&device)? => {
                Filesystem::format_device_with_options(&mut device, options())
                    .map_err(map_error)?;
            }
            Err(error) => return Err(map_error(error)),
        }
        Filesystem::mount_device_mut_with_options(device, options()).map_err(map_error)?;
        Ok(Self {
            device,
            max_file_size,
        })
    }

    fn migrate(
        mut source: FlashPartition,
        max_file_size: usize,
        header: &[u8; 12],
        state: [u8; 32],
    ) -> Result<Self, Error> {
        let config = legacy_config(&source, header, max_file_size)?;
        if config.is_empty() || config.len() + 20 > 2 * source.config().block_size {
            return Err(Error::Corrupt);
        }
        let mut target = source.after_blocks(3)?;
        if &state[..16] != STAGING {
            // Claim only unused space. A partial first marker is retryable
            // because no target writes are allowed before marker readback.
            if !can_finish(&state[..16], STAGING)
                || state[16..] != [0xff; 16]
                || !is_erased(&target)?
            {
                return Err(Error::Corrupt);
            }
            source.prog(2, 0, STAGING).map_err(map_error)?;
            if &marker(&source)?[..16] != STAGING {
                return Err(Error::Io);
            }
        }
        if !can_finish(&state[16..], COMMITTED) {
            return Err(Error::Corrupt);
        }
        let mut storage = Self {
            device: target,
            max_file_size,
        };
        // Only a verified staging marker authorizes rebuilding an interrupted
        // format. The original is still outside the target's address range.
        match Filesystem::mount_device_with_options(&target, options()) {
            Ok(_) => {}
            Err(FsError::Corrupt) if state[16..] == [0xff; 16] => {
                Filesystem::format_device_with_options(&mut target, options())
                    .map_err(map_error)?;
            }
            Err(error) => return Err(map_error(error)),
        }
        Filesystem::mount_device_mut_with_options(target, options()).map_err(map_error)?;
        let mut restored = vec![0; max_file_size];
        match storage.read("app.conf", &mut restored) {
            Err(Error::NotFound) if state[16..] == [0xff; 16] => {
                storage.write_atomic("app.conf", &config)?;
            }
            Ok(_) => {}
            Err(error) => return Err(error),
        }
        // read() remounts. Never overwrite a conflicting destination.
        let len = storage.read("app.conf", &mut restored)?;
        if restored.get(..len) != Some(config.as_slice()) {
            return Err(Error::Corrupt);
        }
        source.prog(2, 16, COMMITTED).map_err(map_error)?;
        if !committed(&marker(&source)?) {
            return Err(Error::Io);
        }
        source.erase(0).map_err(map_error)?;
        if config.len() + 20 > source.config().block_size {
            source.erase(1).map_err(map_error)?;
        }
        Ok(storage)
    }
}

impl Storage for LittleFsStorage {
    fn read(&mut self, key: &str, buffer: &mut [u8]) -> Result<usize, Error> {
        validate_key(key)?;
        // Only a missing directory entry is evidence of first boot.
        let fs = Filesystem::mount_device_with_options(&self.device, options())
            .map_err(map_read_error)?;
        let len = fs.stat(key).map_err(map_error)?.size as usize;
        if len > self.max_file_size {
            return Err(Error::Corrupt);
        }
        if len > buffer.len() {
            return Err(Error::BufferTooSmall);
        }
        let read = fs.read_file_into(key, buffer).map_err(map_read_error)?;
        if read != len {
            return Err(Error::Corrupt);
        }
        Ok(read)
    }

    fn write_atomic(&mut self, key: &str, data: &[u8]) -> Result<(), Error> {
        validate_key(key)?;
        if data.len() > self.max_file_size {
            return Err(Error::BufferTooSmall);
        }
        let mut fs =
            Filesystem::mount_device_mut_with_options(self.device, options()).map_err(map_error)?;
        // Remove abandoned staging data; the destination remains intact.
        match fs.remove_file(TEMP_PATH) {
            Ok(()) | Err(FsError::NotFound) => {}
            Err(error) => return Err(map_error(error)),
        }
        fs.write_file(TEMP_PATH, data).map_err(map_error)?;
        fs.sync().map_err(map_error)?;
        fs.rename_file(TEMP_PATH, key).map_err(map_error)?;
        fs.sync().map_err(map_error)
    }
}

fn legacy_config(
    device: &FlashPartition,
    header: &[u8; 12],
    max_file_size: usize,
) -> Result<Vec<u8>, Error> {
    let key_len = header[5] as usize;
    let data_len = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    if header[4] != 1 || key_len != b"app.conf".len() || data_len > max_file_size {
        return Err(Error::Corrupt);
    }
    let mut key = [0; 8];
    device.read(0, 12, &mut key).map_err(map_error)?;
    if &key != b"app.conf" {
        return Err(Error::Corrupt);
    }
    let mut config = vec![0; data_len];
    // The largest legacy record crosses the first erase-block boundary.
    let block_size = device.config().block_size;
    let mut offset = 20;
    let mut remaining = config.as_mut_slice();
    while !remaining.is_empty() {
        let len = remaining.len().min(block_size - offset % block_size);
        device
            .read(
                (offset / block_size) as u32,
                offset % block_size,
                &mut remaining[..len],
            )
            .map_err(map_error)?;
        remaining = &mut remaining[len..];
        offset += len;
    }
    Ok(config)
}

fn is_erased(device: &FlashPartition) -> Result<bool, Error> {
    let geometry = device.config();
    let mut buffer = [0; 256];
    for block in 0..geometry.block_count as u32 {
        for offset in (0..geometry.block_size).step_by(buffer.len()) {
            let len = buffer.len().min(geometry.block_size - offset);
            device
                .read(block, offset, &mut buffer[..len])
                .map_err(map_error)?;
            if buffer[..len].iter().any(|byte| *byte != 0xff) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn validate_key(key: &str) -> Result<(), Error> {
    if key.is_empty()
        || key.len() > MAX_KEY_LEN
        || matches!(key, "." | ".." | ".pending")
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(Error::InvalidKey);
    }
    Ok(())
}

fn map_read_error(error: FsError) -> Error {
    match error {
        FsError::NotFound => Error::Corrupt,
        other => map_error(other),
    }
}

fn map_error(error: FsError) -> Error {
    match error {
        FsError::NotFound => Error::NotFound,
        FsError::NoSpace | FsError::FileTooLarge => Error::BufferTooSmall,
        FsError::Corrupt | FsError::Unsupported | FsError::Utf8 => Error::Corrupt,
        FsError::InvalidPath | FsError::NameTooLong => Error::InvalidKey,
        _ => Error::Io,
    }
}
