//! Read metadata in batches. Unsupported attributes, unusual file types and
//! malformed records fall back to the ordinary walker for just that directory.
use super::FolderSize;
use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const COMMON: u32 =
    libc::ATTR_CMN_NAME | libc::ATTR_CMN_DEVID | libc::ATTR_CMN_OBJTYPE | libc::ATTR_CMN_FILEID;
const FILE: u32 =
    libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE | libc::ATTR_FILE_DATALENGTH;

fn word(record: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(record.get(at..at + 4)?.try_into().ok()?))
}

fn wide(record: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_ne_bytes(record.get(at..at + 8)?.try_into().ok()?))
}

#[derive(Default)]
pub(super) struct Scratch {
    buffer: Vec<u8>,
    children: Vec<PathBuf>,
    links: Vec<(u64, u64, u64)>,
}

impl Scratch {
    pub(super) fn scan(
        &mut self,
        path: &Path,
        dev: u64,
        stop: &AtomicBool,
        live: &AtomicU64,
        totals: &mut FolderSize,
        stack: &mut Vec<PathBuf>,
        seen: &mut std::collections::HashSet<(u64, u64)>,
    ) -> Option<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let fd = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
            .ok()?;
        let mut attrs = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: COMMON | libc::ATTR_CMN_RETURNED_ATTRS,
            volattr: 0,
            dirattr: 0,
            fileattr: FILE,
            forkattr: 0,
        };
        self.buffer.resize(64 * 1024, 0);
        self.children.clear();
        self.links.clear();
        let mut local = FolderSize::default();
        loop {
            if stop.load(Relaxed) {
                return Some(());
            }
            // SAFETY: fd is owned until return. The kernel writes at most
            // buffer.len() bytes. Decode unaligned attributes with checked slices.
            let count = unsafe {
                libc::getattrlistbulk(
                    fd.as_raw_fd(),
                    std::ptr::addr_of_mut!(attrs).cast(),
                    self.buffer.as_mut_ptr().cast(),
                    self.buffer.len(),
                    0,
                )
            };
            if count < 0 {
                return None;
            }
            if count == 0 {
                break;
            }
            let mut bytes = self.buffer.as_slice();
            for _ in 0..count {
                // length, attribute_set_t, attrreference_t, dev, type, file ID;
                // file-only fields follow in bitmap order with 4-byte alignment.
                let len = word(bytes, 0)? as usize;
                let entry = bytes.get(..len)?;
                bytes = bytes.get(len..)?;
                if word(entry, 4)? & COMMON != COMMON {
                    return None;
                }
                if u64::from(word(entry, 32)?) != dev {
                    continue;
                }
                match word(entry, 36)? {
                    2 => {
                        let offset = 24usize.checked_add(word(entry, 24)? as usize)?;
                        let end = offset.checked_add(word(entry, 28)? as usize)?;
                        let name = entry.get(offset..end)?.strip_suffix(&[0])?;
                        if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/')
                        {
                            return None;
                        }
                        self.children
                            .push(path.join(std::ffi::OsStr::from_bytes(name)));
                    }
                    1 if word(entry, 16)? & FILE == FILE => {
                        let allocated = wide(entry, 52)?;
                        let size = wide(entry, 60)?;
                        local.files += 1;
                        if word(entry, 48)? > 1 {
                            self.links.push((wide(entry, 40)?, size, allocated));
                        } else {
                            local.bytes += size;
                            *local.allocated.get_or_insert(0) += allocated;
                        }
                    }
                    _ => return None,
                }
            }
            live.store(totals.bytes + local.bytes, Relaxed);
        }
        // Commit once, so a failed second read cannot double count the first.
        for &(ino, size, allocated) in &self.links {
            if seen.insert((dev, ino)) {
                local.bytes += size;
                *local.allocated.get_or_insert(0) += allocated;
            }
        }
        totals.files += local.files;
        totals.dirs += self.children.len() as u64;
        totals.bytes += local.bytes;
        if let Some(n) = local.allocated {
            *totals.allocated.get_or_insert(0) += n;
        }
        stack.append(&mut self.children);
        Some(())
    }
}
