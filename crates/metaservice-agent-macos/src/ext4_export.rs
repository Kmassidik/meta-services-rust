//! Read-only EXT4 superblock + inode + extent-tree reader writing PAX `tar` archives.
//!
//! Explicitly skips preallocated unwritten blocks past `i_size` (`remaining == 0` guard, BUGLOG #16).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const EXT4_SUPERBLOCK_OFFSET: u64 = 1024;
pub const EXT4_SUPER_MAGIC: u16 = 0xEF53;
pub const EXT4_EXTENT_MAGIC: u16 = 0xF30A;
pub const EXT4_ROOT_INO: u32 = 2;
pub const EXT4_EXTENTS_FL: u32 = 0x0008_0000;
pub const EXT4_UNWRITTEN_EXTENT_THRESHOLD: u16 = 32768;

#[derive(Debug, Clone, Copy)]
pub struct Ext4Superblock {
    pub inodes_count: u32,
    pub blocks_count: u64,
    pub block_size: u32,
    pub blocks_per_group: u32,
    pub inodes_per_group: u32,
    pub inode_size: u16,
    pub desc_size: u16,
}

#[derive(Debug, Clone)]
pub struct Ext4Inode {
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub mtime: u32,
    pub flags: u32,
    pub block_data: [u8; 60],
}

#[derive(Debug, Clone, Copy)]
pub struct Ext4Extent {
    pub logical_block: u32,
    pub len: u16,
    pub unwritten: bool,
    pub physical_block: u64,
}

pub fn export_ext4_to_tar(ext4_path: &Path, tar_path: &Path) -> Result<usize, String> {
    let mut img = File::open(ext4_path)
        .map_err(|e| format!("open ext4 {}: {e}", ext4_path.display()))?;
    let sb = read_superblock(&mut img)?;
    let tar_file = File::create(tar_path)
        .map_err(|e| format!("create tar {}: {e}", tar_path.display()))?;
    let mut builder = tar::Builder::new(tar_file);
    let mut count = 0usize;
    walk_dir(&mut img, &sb, EXT4_ROOT_INO, "", &mut builder, &mut count)?;
    builder.finish().map_err(|e| format!("finish tar: {e}"))?;
    Ok(count)
}

pub fn read_superblock<R: Read + Seek>(r: &mut R) -> Result<Ext4Superblock, String> {
    r.seek(SeekFrom::Start(EXT4_SUPERBLOCK_OFFSET))
        .map_err(|e| format!("seek superblock: {e}"))?;
    let mut buf = [0u8; 1024];
    r.read_exact(&mut buf)
        .map_err(|e| format!("read superblock: {e}"))?;

    let magic = le_u16(&buf, 0x38);
    if magic != EXT4_SUPER_MAGIC {
        return Err(format!("invalid ext4 magic: 0x{magic:04x}"));
    }
    let log_block_size = le_u32(&buf, 0x18);
    let block_size = 1024u32
        .checked_shl(log_block_size)
        .ok_or("invalid ext4 block size shift")?;
    let inode_size = le_u16(&buf, 0x58).max(128);
    let desc_size = le_u16(&buf, 0xFE).max(32);

    Ok(Ext4Superblock {
        inodes_count: le_u32(&buf, 0x00),
        blocks_count: le_u32(&buf, 0x04) as u64,
        block_size,
        blocks_per_group: le_u32(&buf, 0x20),
        inodes_per_group: le_u32(&buf, 0x28),
        inode_size,
        desc_size,
    })
}

pub fn read_inode<R: Read + Seek>(
    r: &mut R,
    sb: &Ext4Superblock,
    ino: u32,
) -> Result<Ext4Inode, String> {
    if ino == 0 || ino > sb.inodes_count {
        return Err(format!("inode out of range: {ino}"));
    }
    let group = (ino - 1) / sb.inodes_per_group;
    let index = (ino - 1) % sb.inodes_per_group;
    let gdt_offset = if sb.block_size == 1024 {
        2048u64
    } else {
        sb.block_size as u64
    };
    let desc_offset = gdt_offset + (group as u64) * (sb.desc_size as u64);
    r.seek(SeekFrom::Start(desc_offset))
        .map_err(|e| format!("seek bg desc: {e}"))?;
    let mut desc = vec![0u8; sb.desc_size as usize];
    r.read_exact(&mut desc)
        .map_err(|e| format!("read bg desc: {e}"))?;
    let inode_table_lo = le_u32(&desc, 0x08) as u64;
    let inode_offset = inode_table_lo * (sb.block_size as u64)
        + (index as u64) * (sb.inode_size as u64);

    r.seek(SeekFrom::Start(inode_offset))
        .map_err(|e| format!("seek inode {ino}: {e}"))?;
    let mut ibuf = vec![0u8; sb.inode_size as usize];
    r.read_exact(&mut ibuf)
        .map_err(|e| format!("read inode {ino}: {e}"))?;

    let size_lo = le_u32(&ibuf, 0x04) as u64;
    let size_hi = le_u32(&ibuf, 0x6C) as u64;
    let mut block_data = [0u8; 60];
    block_data.copy_from_slice(&ibuf[0x28..0x64]);

    Ok(Ext4Inode {
        mode: le_u16(&ibuf, 0x00),
        uid: le_u16(&ibuf, 0x02) as u32,
        gid: le_u16(&ibuf, 0x18) as u32,
        size: size_lo | (size_hi << 32),
        mtime: le_u32(&ibuf, 0x10),
        flags: le_u32(&ibuf, 0x20),
        block_data,
    })
}

/// Reads file data from an inode's extent tree, skipping preallocated unwritten blocks
/// and stopping cleanly once `remaining == 0` (BUGLOG #16).
pub fn read_inode_data<R: Read + Seek>(
    r: &mut R,
    sb: &Ext4Superblock,
    inode: &Ext4Inode,
) -> Result<Vec<u8>, String> {
    if (inode.flags & EXT4_EXTENTS_FL) == 0 {
        return Err("only extent-based ext4 inodes are supported".to_string());
    }
    let extents = parse_extent_node(r, sb, &inode.block_data)?;
    let mut out = Vec::with_capacity(inode.size as usize);
    let mut remaining = inode.size;
    let bs = sb.block_size as u64;

    for ext in extents {
        if remaining == 0 {
            break;
        }
        let ext_bytes = (ext.len as u64) * bs;
        let to_read = remaining.min(ext_bytes) as usize;
        if ext.unwritten {
            out.resize(out.len() + to_read, 0u8);
            remaining -= to_read as u64;
            continue;
        }
        let offset = ext.physical_block * bs;
        r.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("seek extent block {}: {e}", ext.physical_block))?;
        let start = out.len();
        out.resize(start + to_read, 0u8);
        r.read_exact(&mut out[start..start + to_read])
            .map_err(|e| format!("read extent data: {e}"))?;
        remaining -= to_read as u64;
    }
    Ok(out)
}

fn parse_extent_node<R: Read + Seek>(
    r: &mut R,
    sb: &Ext4Superblock,
    node: &[u8],
) -> Result<Vec<Ext4Extent>, String> {
    if node.len() < 12 {
        return Err("extent header too short".to_string());
    }
    let magic = le_u16(node, 0);
    if magic != EXT4_EXTENT_MAGIC {
        return Err(format!("invalid extent magic: 0x{magic:04x}"));
    }
    let entries = le_u16(node, 2) as usize;
    let depth = le_u16(node, 6);
    let mut result = Vec::new();

    if depth == 0 {
        for i in 0..entries {
            let off = 12 + i * 12;
            if off + 12 > node.len() {
                break;
            }
            let raw_len = le_u16(node, off + 4);
            let unwritten = raw_len > EXT4_UNWRITTEN_EXTENT_THRESHOLD;
            let len = if unwritten {
                raw_len - EXT4_UNWRITTEN_EXTENT_THRESHOLD
            } else {
                raw_len
            };
            let start_hi = le_u16(node, off + 6) as u64;
            let start_lo = le_u32(node, off + 8) as u64;
            result.push(Ext4Extent {
                logical_block: le_u32(node, off),
                len,
                unwritten,
                physical_block: start_lo | (start_hi << 32),
            });
        }
        return Ok(result);
    }

    for i in 0..entries {
        let off = 12 + i * 12;
        if off + 12 > node.len() {
            break;
        }
        let leaf_lo = le_u32(node, off + 4) as u64;
        let leaf_hi = le_u16(node, off + 8) as u64;
        let child_block = leaf_lo | (leaf_hi << 32);
        r.seek(SeekFrom::Start(child_block * (sb.block_size as u64)))
            .map_err(|e| format!("seek extent child: {e}"))?;
        let mut child_buf = vec![0u8; sb.block_size as usize];
        r.read_exact(&mut child_buf)
            .map_err(|e| format!("read extent child: {e}"))?;
        result.extend(parse_extent_node(r, sb, &child_buf)?);
    }
    Ok(result)
}

fn walk_dir<R: Read + Seek, W: Write>(
    r: &mut R,
    sb: &Ext4Superblock,
    ino: u32,
    prefix: &str,
    builder: &mut tar::Builder<W>,
    count: &mut usize,
) -> Result<(), String> {
    let dir_inode = read_inode(r, sb, ino)?;
    let data = read_inode_data(r, sb, &dir_inode)?;
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let child_ino = le_u32(&data, pos);
        let rec_len = le_u16(&data, pos + 4) as usize;
        let name_len = data[pos + 6] as usize;
        if rec_len < 8 || pos + rec_len > data.len() {
            break;
        }
        if child_ino != 0 && name_len > 0 && pos + 8 + name_len <= data.len() {
            let name = String::from_utf8_lossy(&data[pos + 8..pos + 8 + name_len]).into_owned();
            if name != "." && name != ".." {
                let rel = if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}/{name}")
                };
                emit_entry(r, sb, child_ino, &rel, builder, count)?;
            }
        }
        pos += rec_len;
    }
    Ok(())
}

fn emit_entry<R: Read + Seek, W: Write>(
    r: &mut R,
    sb: &Ext4Superblock,
    ino: u32,
    rel_path: &str,
    builder: &mut tar::Builder<W>,
    count: &mut usize,
) -> Result<(), String> {
    let inode = read_inode(r, sb, ino)?;
    let ftype = inode.mode & 0xF000;
    let mut header = tar::Header::new_gnu();
    header.set_uid(inode.uid as u64);
    header.set_gid(inode.gid as u64);
    header.set_mode((inode.mode & 0x0FFF) as u32);
    header.set_mtime(inode.mtime as u64);

    if ftype == 0x4000 {
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        builder
            .append_data(&mut header, rel_path, std::io::empty())
            .map_err(|e| format!("append dir {rel_path}: {e}"))?;
        *count += 1;
        return walk_dir(r, sb, ino, rel_path, builder, count);
    }
    if ftype == 0x8000 {
        let bytes = read_inode_data(r, sb, &inode)?;
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(bytes.len() as u64);
        builder
            .append_data(&mut header, rel_path, bytes.as_slice())
            .map_err(|e| format!("append file {rel_path}: {e}"))?;
        *count += 1;
    }
    Ok(())
}

fn le_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn le_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn write_le_u16(buf: &mut [u8], off: usize, v: u16) {
        buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn write_le_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn preallocated_unwritten_extent_past_eof_is_skipped_cleanly() {
        // Synthetic 4096-byte block EXT4 image with 10 blocks
        let bs = 4096usize;
        let mut img = vec![0u8; bs * 10];

        // Superblock at offset 1024
        write_le_u32(&mut img, 1024 + 0x00, 16); // inodes_count
        write_le_u32(&mut img, 1024 + 0x04, 10); // blocks_count
        write_le_u32(&mut img, 1024 + 0x18, 2); // log_block_size -> 4096
        write_le_u32(&mut img, 1024 + 0x20, 10); // blocks_per_group
        write_le_u32(&mut img, 1024 + 0x28, 16); // inodes_per_group
        write_le_u16(&mut img, 1024 + 0x38, EXT4_SUPER_MAGIC);
        write_le_u16(&mut img, 1024 + 0x58, 256); // inode_size
        write_le_u16(&mut img, 1024 + 0xFE, 32); // desc_size

        // Group descriptor at block 1 (offset 4096): inode table at block 2
        write_le_u32(&mut img, bs + 0x08, 2);

        // File payload in block 5
        let payload = b"hello-ext4-buglog16";
        img[5 * bs..5 * bs + payload.len()].copy_from_slice(payload);

        // Inode 3 (index 2 in inode table at block 2): regular file with 2 extents:
        // Extent 0: block 5, len 1 (written)
        // Extent 1: block 999999 (out of bounds!), len 32768 + 4 (preallocated unwritten past EOF!)
        let ino3_off = 2 * bs + 2 * 256;
        write_le_u16(&mut img, ino3_off + 0x00, 0x81A4);
        write_le_u32(&mut img, ino3_off + 0x04, payload.len() as u32);
        write_le_u32(&mut img, ino3_off + 0x20, EXT4_EXTENTS_FL);

        let ext_off = ino3_off + 0x28;
        write_le_u16(&mut img, ext_off, EXT4_EXTENT_MAGIC);
        write_le_u16(&mut img, ext_off + 2, 2); // 2 extents
        write_le_u16(&mut img, ext_off + 4, 4);
        write_le_u16(&mut img, ext_off + 6, 0); // depth 0

        // Extent 0
        write_le_u32(&mut img, ext_off + 12, 0);
        write_le_u16(&mut img, ext_off + 16, 1);
        write_le_u32(&mut img, ext_off + 20, 5);

        // Extent 1 (preallocated unwritten past EOF, pointing to invalid block 999999)
        write_le_u32(&mut img, ext_off + 24, 1);
        write_le_u16(&mut img, ext_off + 28, EXT4_UNWRITTEN_EXTENT_THRESHOLD + 4);
        write_le_u32(&mut img, ext_off + 32, 999_999);

        let mut cursor = Cursor::new(img);
        let sb = read_superblock(&mut cursor).expect("superblock");
        let inode = read_inode(&mut cursor, &sb, 3).expect("inode 3");
        let data = read_inode_data(&mut cursor, &sb, &inode).expect("read data");
        assert_eq!(data, payload);
    }
}
