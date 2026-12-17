//! Slot B activation helpers for EDL flashing: GPT A/B partition attribute
//! switching and `super` LP metadata slot 1 (`_b`) population.

use super::*;
use ltbox_core::live_tr;
use std::collections::{BTreeSet, HashMap};

const GPT_SIGNATURE: &[u8; 8] = b"EFI PART";
const GPT_MIN_HEADER_SIZE: usize = 92;
const GPT_MIN_ENTRY_SIZE: usize = 128;

const GPT_ATTR_PRIORITY_SHIFT: u32 = 48;
const GPT_ATTR_PRIORITY_MASK: u64 = 0x3 << GPT_ATTR_PRIORITY_SHIFT;
const GPT_ATTR_ACTIVE_BIT: u64 = 1 << 50;
// PRIORITY=3 (3<<48) | ACTIVE=1 (1<<50) | RETRIES=7 (7<<51), with
// BOOT_SUCCESSFUL (bit 54) and UNBOOTABLE (bit 55) cleared.
const GPT_ATTR_SLOT_ACTIVE_BITS: u64 = 0x3F << GPT_ATTR_PRIORITY_SHIFT;
const GPT_ATTR_AB_BYTE_MASK: u64 = 0xFF << GPT_ATTR_PRIORITY_SHIFT;

const LP_GEOMETRY_OFFSET: usize = 4096;
const LP_GEOMETRY_MAGIC: u32 = 0x616c_4467;
const LP_METADATA_OFFSET: usize = 12288;
const LP_METADATA_HEADER_MAGIC: u32 = 0x414C_5030;
const LP_MIN_HEADER_SIZE: usize = 128;
const LP_MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;
const LP_PARTITION_ENTRY_MIN: usize = 52;
const LP_GROUP_ENTRY_MIN: usize = 48;

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32> {
    let bytes: [u8; 4] = buf
        .get(off..off + 4)
        .ok_or_else(|| EdlError::Session("unexpected EOF reading u32".into()))?
        .try_into()
        .map_err(|_| EdlError::Session("u32 slice conversion failed".into()))?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64_le(buf: &[u8], off: usize) -> Result<u64> {
    let bytes: [u8; 8] = buf
        .get(off..off + 8)
        .ok_or_else(|| EdlError::Session("unexpected EOF reading u64".into()))?
        .try_into()
        .map_err(|_| EdlError::Session("u64 slice conversion failed".into()))?;
    Ok(u64::from_le_bytes(bytes))
}

fn write_u32_le(buf: &mut [u8], off: usize, val: u32) -> Result<()> {
    let dst = buf
        .get_mut(off..off + 4)
        .ok_or_else(|| EdlError::Session("unexpected EOF writing u32".into()))?;
    dst.copy_from_slice(&val.to_le_bytes());
    Ok(())
}

fn write_u64_le(buf: &mut [u8], off: usize, val: u64) -> Result<()> {
    let dst = buf
        .get_mut(off..off + 8)
        .ok_or_else(|| EdlError::Session("unexpected EOF writing u64".into()))?;
    dst.copy_from_slice(&val.to_le_bytes());
    Ok(())
}

/// Standard IEEE 802.3 CRC-32 (`0xEDB88320`), matching UEFI GPT checksums.
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn parse_gpt_utf16_name(entry: &[u8]) -> String {
    let name_bytes = &entry[56..128];
    let mut units = Vec::with_capacity(36);
    for &chunk in name_bytes.as_chunks::<2>().0 {
        let code = u16::from_le_bytes(chunk);
        if code == 0 {
            break;
        }
        units.push(code);
    }
    String::from_utf16_lossy(&units)
}

fn split_ab_name(name: &str) -> Option<(String, bool)> {
    if let Some(base) = name.strip_suffix("_a").or_else(|| name.strip_suffix("_A")) {
        (!base.is_empty()).then(|| (base.to_ascii_lowercase(), false))
    } else if let Some(base) = name.strip_suffix("_b").or_else(|| name.strip_suffix("_B")) {
        (!base.is_empty()).then(|| (base.to_ascii_lowercase(), true))
    } else {
        None
    }
}

fn update_gpt_header_crcs(header: &mut [u8], entries_crc: u32) -> Result<()> {
    if header.len() < GPT_MIN_HEADER_SIZE || &header[0..8] != GPT_SIGNATURE {
        return Err(EdlError::Session("invalid GPT header signature".into()));
    }
    let header_size = read_u32_le(header, 12)? as usize;
    if header_size < GPT_MIN_HEADER_SIZE || header_size > header.len() {
        return Err(EdlError::Session(format!(
            "invalid GPT header size: {header_size}"
        )));
    }
    write_u32_le(header, 88, entries_crc)?;
    write_u32_le(header, 16, 0)?;
    let header_crc = crc32_ieee(&header[..header_size]);
    write_u32_le(header, 16, header_crc)?;
    Ok(())
}

struct GptAbPairs {
    entry_sz: usize,
    total_entries_bytes: usize,
    matched: Vec<(String, usize, usize)>,
}

fn collect_ab_pairs(entries: &[u8], num_entries: u32, entry_size: u32) -> Result<GptAbPairs> {
    let entry_sz = entry_size as usize;
    if entry_sz < GPT_MIN_ENTRY_SIZE {
        return Err(EdlError::Session(format!(
            "unsupported GPT partition entry size: {entry_sz}"
        )));
    }
    let total_entries_bytes = (num_entries as usize)
        .checked_mul(entry_sz)
        .ok_or_else(|| EdlError::Session("GPT entries byte size overflow".into()))?;
    if entries.len() < total_entries_bytes {
        return Err(EdlError::Session(
            "GPT partition entry buffer shorter than header count".into(),
        ));
    }

    let mut pairs: HashMap<String, (Option<usize>, Option<usize>)> = HashMap::new();
    for index in 0..num_entries as usize {
        let start = index * entry_sz;
        let entry = &entries[start..start + entry_sz];
        if entry[0..16].iter().all(|&b| b == 0) {
            continue;
        }
        let name = parse_gpt_utf16_name(entry);
        if let Some((base, is_b)) = split_ab_name(&name) {
            let slot_pair = pairs.entry(base).or_insert((None, None));
            if is_b {
                slot_pair.1 = Some(index);
            } else {
                slot_pair.0 = Some(index);
            }
        }
    }

    let mut matched: Vec<(String, usize, usize)> = pairs
        .into_iter()
        .filter_map(|(base, (a, b))| Some((base, a?, b?)))
        .collect();
    matched.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(GptAbPairs {
        entry_sz,
        total_entries_bytes,
        matched,
    })
}

fn detect_active_slot_in_gpt_entries(
    entries: &[u8],
    num_entries: u32,
    entry_size: u32,
) -> Result<Option<FlashSlot>> {
    let pairs = collect_ab_pairs(entries, num_entries, entry_size)?;
    let mut fallback = None;
    for (base, idx_a, idx_b) in pairs.matched {
        let attr_a = read_u64_le(entries, idx_a * pairs.entry_sz + 48)?;
        let attr_b = read_u64_le(entries, idx_b * pairs.entry_sz + 48)?;
        let active_a = (attr_a & GPT_ATTR_ACTIVE_BIT) != 0;
        let active_b = (attr_b & GPT_ATTR_ACTIVE_BIT) != 0;
        let detected = match (active_a, active_b) {
            (true, false) => Some(FlashSlot::A),
            (false, true) => Some(FlashSlot::B),
            _ => None,
        };
        if let Some(slot) = detected {
            if base == "boot" {
                return Ok(Some(slot));
            }
            if fallback.is_none() {
                fallback = Some(slot);
            }
        }
    }
    Ok(fallback)
}

/// The active slot all LUNs agree on, or `None` when none reports one.
/// LUNs that disagree mean the device is already in a mixed state; refuse to
/// guess which type GUIDs to swap.
fn consistent_active_slot(detected: &[(u8, Option<FlashSlot>)]) -> Result<Option<FlashSlot>> {
    let mut agreed: Option<(u8, FlashSlot)> = None;
    for &(lun, slot) in detected {
        let Some(slot) = slot else { continue };
        match agreed {
            None => agreed = Some((lun, slot)),
            Some((first_lun, first)) if first != slot => {
                return Err(EdlError::Session(format!(
                    "GPT active slot differs between LUN {first_lun} ({}) and LUN {lun} ({}); refusing to switch",
                    first.suffix(),
                    slot.suffix()
                )));
            }
            Some(_) => {}
        }
    }
    Ok(agreed.map(|(_, slot)| slot))
}

/// Update primary/backup GPT headers and partition entries so `target` (`_a`
/// or `_b`) is active (type GUIDs swapped when switching away from the other
/// slot, `boot` / active slot bits promoted to active+priority=3+retries=7,
/// inactive slot deactivated, and CRCs rebuilt).
/// Returns `Ok(true)` if any A/B pair existed and tables were updated.
pub(super) fn activate_slot_in_gpt_tables(
    primary_header: &mut [u8],
    backup_header: &mut [u8],
    entries: &mut [u8],
    num_entries: u32,
    entry_size: u32,
    target: FlashSlot,
    swap_type_guids: bool,
) -> Result<bool> {
    let pairs = collect_ab_pairs(entries, num_entries, entry_size)?;
    if pairs.matched.is_empty() {
        return Ok(false);
    }

    for (base, idx_a, idx_b) in pairs.matched {
        let (off_target, off_other) = match target {
            FlashSlot::A => (idx_a * pairs.entry_sz, idx_b * pairs.entry_sz),
            FlashSlot::B => (idx_b * pairs.entry_sz, idx_a * pairs.entry_sz),
        };

        // Swap partition type GUIDs if Qualcomm marked active/inactive slots
        // with distinct type GUIDs and we are changing from the opposite slot.
        if swap_type_guids {
            let mut type_target = [0u8; 16];
            let mut type_other = [0u8; 16];
            type_target.copy_from_slice(&entries[off_target..off_target + 16]);
            type_other.copy_from_slice(&entries[off_other..off_other + 16]);
            if type_target != type_other {
                entries[off_target..off_target + 16].copy_from_slice(&type_other);
                entries[off_other..off_other + 16].copy_from_slice(&type_target);
            }
        }

        let attr_target = read_u64_le(entries, off_target + 48)?;
        let attr_other = read_u64_le(entries, off_other + 48)?;
        if base == "boot"
            || (attr_other & GPT_ATTR_ACTIVE_BIT) != 0
            || (attr_target & GPT_ATTR_ACTIVE_BIT) != 0
        {
            let new_attr_target =
                (attr_target & !GPT_ATTR_AB_BYTE_MASK) | GPT_ATTR_SLOT_ACTIVE_BITS;
            let new_attr_other =
                (attr_other & !GPT_ATTR_ACTIVE_BIT & !GPT_ATTR_PRIORITY_MASK) | (2u64 << 48);
            write_u64_le(entries, off_target + 48, new_attr_target)?;
            write_u64_le(entries, off_other + 48, new_attr_other)?;
        }
    }

    let entries_crc = crc32_ieee(&entries[..pairs.total_entries_bytes]);
    update_gpt_header_crcs(primary_header, entries_crc)?;
    update_gpt_header_crcs(backup_header, entries_crc)?;
    Ok(true)
}

fn cstr_bytes(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    &field[..end]
}

fn swap_lp_name_ab(name_field: &mut [u8]) {
    let len = cstr_bytes(name_field).len();
    if len >= 2 {
        if &name_field[len - 2..len] == b"_a" {
            name_field[len - 1] = b'b';
        } else if &name_field[len - 2..len] == b"_b" {
            name_field[len - 1] = b'a';
        }
    }
}

struct LpTableDesc {
    offset: u32,
    count: u32,
    entry_size: u32,
}

struct LpSlotDims {
    header_size: usize,
    tables_size: usize,
    partitions: LpTableDesc,
    groups: LpTableDesc,
}

fn parse_lp_slot_dims(slot: &[u8]) -> Result<LpSlotDims> {
    if slot.len() < LP_MIN_HEADER_SIZE || read_u32_le(slot, 0)? != LP_METADATA_HEADER_MAGIC {
        return Err(EdlError::Session("invalid LP metadata header magic".into()));
    }
    let header_size = read_u32_le(slot, 8)? as usize;
    let tables_size = read_u32_le(slot, 44)? as usize;
    let end = header_size
        .checked_add(tables_size)
        .ok_or_else(|| EdlError::Session("LP metadata size overflow".into()))?;
    if header_size < LP_MIN_HEADER_SIZE || end > slot.len() {
        return Err(EdlError::Session(
            "LP metadata header/table bounds exceed slot size".into(),
        ));
    }
    let partitions = LpTableDesc {
        offset: read_u32_le(slot, 80)?,
        count: read_u32_le(slot, 84)?,
        entry_size: read_u32_le(slot, 88)?,
    };
    let groups = LpTableDesc {
        offset: read_u32_le(slot, 104)?,
        count: read_u32_le(slot, 108)?,
        entry_size: read_u32_le(slot, 112)?,
    };
    Ok(LpSlotDims {
        header_size,
        tables_size,
        partitions,
        groups,
    })
}

fn lp_slot_has_active_b(slot: &[u8]) -> Result<bool> {
    if slot.len() < LP_MIN_HEADER_SIZE || read_u32_le(slot, 0)? != LP_METADATA_HEADER_MAGIC {
        return Ok(false);
    }
    let dims = parse_lp_slot_dims(slot)?;
    let part_off = dims.partitions.offset as usize;
    let part_count = dims.partitions.count as usize;
    let part_sz = dims.partitions.entry_size as usize;
    if part_sz < LP_PARTITION_ENTRY_MIN {
        return Ok(false);
    }
    let tables = &slot[dims.header_size..dims.header_size + dims.tables_size];
    for i in 0..part_count {
        let Some(entry_start) = part_off.checked_add(i * part_sz) else {
            return Err(EdlError::Session("LP partition offset overflow".into()));
        };
        let entry_end = entry_start + part_sz;
        let Some(entry) = tables.get(entry_start..entry_end) else {
            return Err(EdlError::Session("LP partition entry out of bounds".into()));
        };
        let num_extents = read_u32_le(entry, 44)?;
        if num_extents > 0 && cstr_bytes(&entry[0..36]).ends_with(b"_b") {
            return Ok(true);
        }
    }
    Ok(false)
}

fn lp_slot_has_active_a(slot: &[u8]) -> Result<bool> {
    let dims = parse_lp_slot_dims(slot)?;
    let part_off = dims.partitions.offset as usize;
    let part_count = dims.partitions.count as usize;
    let part_sz = dims.partitions.entry_size as usize;
    if part_sz < LP_PARTITION_ENTRY_MIN {
        return Ok(false);
    }
    let tables = &slot[dims.header_size..dims.header_size + dims.tables_size];
    for i in 0..part_count {
        let Some(entry_start) = part_off.checked_add(i * part_sz) else {
            return Err(EdlError::Session("LP partition offset overflow".into()));
        };
        let entry_end = entry_start + part_sz;
        let Some(entry) = tables.get(entry_start..entry_end) else {
            return Err(EdlError::Session("LP partition entry out of bounds".into()));
        };
        let num_extents = read_u32_le(entry, 44)?;
        if num_extents > 0 && cstr_bytes(&entry[0..36]).ends_with(b"_a") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Populate `super`'s LP metadata slot 1 (`_b`) by cloning slot 0 (`_a`),
/// swapping `_a` <-> `_b` names in the partition and group tables, and
/// recomputing `tables_checksum` and `header_checksum`. Writes both primary
/// and backup slot 1 copies. Returns `Ok(false)` when no update is needed.
pub(super) fn populate_super_slot_b_metadata(buf: &mut [u8]) -> Result<bool> {
    if buf.len() < LP_METADATA_OFFSET || read_u32_le(buf, LP_GEOMETRY_OFFSET)? != LP_GEOMETRY_MAGIC
    {
        return Ok(false);
    }
    let struct_size = read_u32_le(buf, LP_GEOMETRY_OFFSET + 4)? as usize;
    let metadata_max_size = read_u32_le(buf, LP_GEOMETRY_OFFSET + 40)? as usize;
    let metadata_slot_count = read_u32_le(buf, LP_GEOMETRY_OFFSET + 44)? as usize;
    if struct_size < 52
        || metadata_max_size < 4096
        || !metadata_max_size.is_multiple_of(4096)
        || metadata_slot_count < 2
    {
        return Ok(false);
    }
    let total_slots = metadata_slot_count
        .checked_mul(2)
        .and_then(|slots| slots.checked_mul(metadata_max_size))
        .and_then(|bytes| bytes.checked_add(LP_METADATA_OFFSET))
        .ok_or_else(|| EdlError::Session("LP metadata region size overflow".into()))?;
    if buf.len() < total_slots {
        return Err(EdlError::Session(
            "super metadata buffer shorter than geometry layout".into(),
        ));
    }

    let primary_slot0_off = LP_METADATA_OFFSET;
    let primary_slot1_off = LP_METADATA_OFFSET + metadata_max_size;
    let backup_slot1_off = LP_METADATA_OFFSET + (metadata_slot_count + 1) * metadata_max_size;

    let slot0 = &buf[primary_slot0_off..primary_slot0_off + metadata_max_size];
    if read_u32_le(slot0, 0)? != LP_METADATA_HEADER_MAGIC {
        return Ok(false);
    }
    if !lp_slot_has_active_a(slot0)? {
        return Ok(false);
    }
    let slot1 = &buf[primary_slot1_off..primary_slot1_off + metadata_max_size];
    if lp_slot_has_active_b(slot1)? {
        return Ok(false);
    }

    let mut cloned = slot0.to_vec();
    let dims = parse_lp_slot_dims(&cloned)?;
    let header_size = dims.header_size;
    let tables_size = dims.tables_size;
    let part_off = dims.partitions.offset as usize;
    let part_count = dims.partitions.count as usize;
    let part_sz = dims.partitions.entry_size as usize;
    let group_off = dims.groups.offset as usize;
    let group_count = dims.groups.count as usize;
    let group_sz = dims.groups.entry_size as usize;
    if part_sz < LP_PARTITION_ENTRY_MIN || group_sz < LP_GROUP_ENTRY_MIN {
        return Err(EdlError::Session("unsupported LP table entry size".into()));
    }

    {
        let tables = &mut cloned[header_size..header_size + tables_size];
        for i in 0..part_count {
            let entry_start = part_off + i * part_sz;
            let entry_end = entry_start + part_sz;
            let entry = tables
                .get_mut(entry_start..entry_end)
                .ok_or_else(|| EdlError::Session("LP partition entry out of bounds".into()))?;
            swap_lp_name_ab(&mut entry[0..36]);
        }
        for i in 0..group_count {
            let entry_start = group_off + i * group_sz;
            let entry_end = entry_start + group_sz;
            let entry = tables
                .get_mut(entry_start..entry_end)
                .ok_or_else(|| EdlError::Session("LP group entry out of bounds".into()))?;
            swap_lp_name_ab(&mut entry[0..36]);
        }
    }

    let tables_checksum =
        ltbox_core::crypto::sha256_bytes(&cloned[header_size..header_size + tables_size]);
    cloned[48..80].copy_from_slice(&tables_checksum);
    cloned[12..44].fill(0);
    let header_checksum = ltbox_core::crypto::sha256_bytes(&cloned[..header_size]);
    cloned[12..44].copy_from_slice(&header_checksum);

    buf[primary_slot1_off..primary_slot1_off + metadata_max_size].copy_from_slice(&cloned);
    buf[backup_slot1_off..backup_slot1_off + metadata_max_size].copy_from_slice(&cloned);
    Ok(true)
}

#[derive(Clone)]
struct LunGpt {
    lun: u8,
    primary_header: Vec<u8>,
    backup_header: Vec<u8>,
    entries: Vec<u8>,
    primary_entry_lba: u64,
    backup_lba: u64,
    backup_entry_lba: u64,
    num_entries: u32,
    entry_size: u32,
}

impl EdlSession {
    fn write_raw_sectors(
        &mut self,
        label: &str,
        lun: u8,
        start_lba: u64,
        data: &[u8],
    ) -> Result<()> {
        let sector_size = self.dev.fh_config().storage_sector_size;
        if sector_size == 0 {
            return Err(EdlError::Session("storage sector size is zero".into()));
        }
        let num_sectors = data.len().div_ceil(sector_size);
        let mut cursor = Cursor::new(data);
        qdl::firehose_program_storage_with_progress(
            &mut self.dev,
            &mut cursor,
            label,
            num_sectors,
            0,
            lun,
            &start_lba.to_string(),
            |_, _| {},
        )
        .map_err(|e| EdlError::Session(format!("Write {label} on LUN {lun} failed: {e}")))
    }

    /// Write one LUN's primary and backup GPT (header + entries).
    fn write_lun_gpt(&mut self, item: &LunGpt) -> Result<()> {
        self.write_raw_sectors("PrimaryGPTHeader", item.lun, 1, &item.primary_header)?;
        self.write_raw_sectors(
            "PrimaryGPTEntries",
            item.lun,
            item.primary_entry_lba,
            &item.entries,
        )?;
        self.write_raw_sectors(
            "BackupGPTEntries",
            item.lun,
            item.backup_entry_lba,
            &item.entries,
        )?;
        self.write_raw_sectors(
            "BackupGPTHeader",
            item.lun,
            item.backup_lba,
            &item.backup_header,
        )
    }

    /// Update primary and backup GPT headers/entries on `luns` so `target`
    /// (`_a` or `_b`) is marked active and bootable.
    pub(super) fn activate_gpt_slot_for_luns(
        &mut self,
        target: FlashSlot,
        luns: &[u8],
    ) -> Result<usize> {
        let sector_size = self.dev.fh_config().storage_sector_size;
        if sector_size == 0 {
            return Err(EdlError::Session("storage sector size is zero".into()));
        }
        let unique_luns: BTreeSet<u8> = luns.iter().copied().collect();
        let mut scanned = Vec::new();
        for lun in unique_luns {
            // Every LUN is read before anything is written. A LUN that cannot
            // be read aborts the whole switch: skipping it would leave that LUN
            // on the old slot while the others move, a mixed-slot device.
            let mut primary_cursor = Cursor::new(Vec::<u8>::new());
            qdl::firehose_read_storage(&mut self.dev, &mut primary_cursor, 1, 0, lun, 1).map_err(
                |e| EdlError::Session(format!("Read primary GPT header LUN {lun} failed: {e}")),
            )?;
            let mut primary_header = primary_cursor.into_inner();
            if primary_header.len() < sector_size {
                primary_header.resize(sector_size, 0);
            }
            if primary_header.len() < GPT_MIN_HEADER_SIZE || &primary_header[0..8] != GPT_SIGNATURE
            {
                // No GPT on this LUN: nothing to switch here.
                continue;
            }

            let backup_lba = read_u64_le(&primary_header, 32)?;
            let primary_entry_lba = read_u64_le(&primary_header, 72)?;
            let num_entries = read_u32_le(&primary_header, 80)?;
            let entry_size = read_u32_le(&primary_header, 84)?;
            let entries_bytes = (num_entries as usize)
                .checked_mul(entry_size as usize)
                .ok_or_else(|| EdlError::Session("GPT entries size overflow".into()))?;
            let entries_sectors = entries_bytes.div_ceil(sector_size);
            if entries_sectors == 0 || entries_sectors as u64 > Self::MAX_GPT_METADATA_SECTORS {
                continue;
            }

            let mut entries_cursor = Cursor::new(Vec::<u8>::new());
            qdl::firehose_read_storage(
                &mut self.dev,
                &mut entries_cursor,
                entries_sectors,
                0,
                lun,
                primary_entry_lba,
            )
            .map_err(|e| EdlError::Session(format!("Read GPT entries LUN {lun} failed: {e}")))?;
            let mut entries = entries_cursor.into_inner();
            if entries.len() < entries_sectors * sector_size {
                entries.resize(entries_sectors * sector_size, 0);
            }

            let mut backup_cursor = Cursor::new(Vec::<u8>::new());
            qdl::firehose_read_storage(&mut self.dev, &mut backup_cursor, 1, 0, lun, backup_lba)
                .map_err(|e| EdlError::Session(format!("Read backup GPT LUN {lun} failed: {e}")))?;
            let mut backup_header = backup_cursor.into_inner();
            if backup_header.len() < sector_size {
                backup_header.resize(sector_size, 0);
            }
            if backup_header.len() < GPT_MIN_HEADER_SIZE || &backup_header[0..8] != GPT_SIGNATURE {
                return Err(EdlError::Session(format!(
                    "LUN {lun} backup GPT header at LBA {backup_lba} is invalid"
                )));
            }
            let backup_entry_lba = read_u64_le(&backup_header, 72)?;

            scanned.push(LunGpt {
                lun,
                primary_header,
                backup_header,
                entries,
                primary_entry_lba,
                backup_lba,
                backup_entry_lba,
                num_entries,
                entry_size,
            });
        }

        let detected: Vec<(u8, Option<FlashSlot>)> = scanned
            .iter()
            .map(|item| {
                detect_active_slot_in_gpt_entries(&item.entries, item.num_entries, item.entry_size)
                    .map(|slot| (item.lun, slot))
            })
            .collect::<Result<_>>()?;
        let detected_active = consistent_active_slot(&detected)?;
        let swap_type_guids = match detected_active {
            Some(current) => current != target,
            None => target == FlashSlot::B,
        };

        // Patch every table in memory first, so a malformed LUN fails before any write.
        let mut pending = Vec::new();
        for item in scanned {
            let original = item.clone();
            let mut patched = item;
            if activate_slot_in_gpt_tables(
                &mut patched.primary_header,
                &mut patched.backup_header,
                &mut patched.entries,
                patched.num_entries,
                patched.entry_size,
                target,
                swap_type_guids,
            )? {
                pending.push((original, patched));
            }
        }

        let mut written: Vec<&LunGpt> = Vec::new();
        let mut updated = 0usize;
        for (original, item) in &pending {
            if let Err(err) = self.write_lun_gpt(item) {
                // Put back the LUNs already switched (and this one, which may be
                // half written) so the device stays on a single slot.
                written.push(original);
                let restore_failed = written
                    .iter()
                    .filter(|prev| self.write_lun_gpt(prev).is_err())
                    .map(|prev| prev.lun.to_string())
                    .collect::<Vec<_>>();
                return Err(if restore_failed.is_empty() {
                    err
                } else {
                    EdlError::Session(format!(
                        "{err}; restoring the original GPT also failed on LUN {}",
                        restore_failed.join(", ")
                    ))
                });
            }
            written.push(original);
            updated += 1;
            match target {
                FlashSlot::A => {
                    live_tr!("EDL", "live_edl_slot_a_gpt_updated", lun = item.lun);
                }
                FlashSlot::B => {
                    live_tr!("Flash", "live_flash_slot_b_gpt_updated", lun = item.lun);
                }
            }
        }
        Ok(updated)
    }

    /// Update primary and backup GPT headers/entries on `luns` so `_b` is
    /// marked active and bootable.
    pub(super) fn activate_gpt_slot_b_for_luns(&mut self, luns: &[u8]) -> Result<()> {
        self.activate_gpt_slot_for_luns(FlashSlot::B, luns)?;
        Ok(())
    }

    /// Switch the device's active A/B boot slot over EDL by updating GPT
    /// slot attributes/type GUIDs across UFS LUNs 0..=5 and setting the
    /// bootable UFS LUN (`1` for `xbl_a`, `2` for `xbl_b`).
    pub fn switch_active_slot(&mut self, target: FlashSlot) -> Result<()> {
        const ALL_UFS_LUNS: [u8; 6] = [0, 1, 2, 3, 4, 5];
        let updated = self.activate_gpt_slot_for_luns(target, &ALL_UFS_LUNS)?;
        if updated == 0 {
            return Err(EdlError::Session(
                "no A/B partition pairs found in device GPT".into(),
            ));
        }
        self.set_active_slot(target)
    }

    /// Populate `super` LP metadata slot 1 (`_b`) on LUN 0 when a flashed
    /// `super.img` only populated slot 0 (`_a`).
    pub(super) fn populate_super_slot_b_on_device(&mut self) -> Result<()> {
        let sector_size = self.dev.fh_config().storage_sector_size;
        if sector_size == 0 {
            return Err(EdlError::Session("storage sector size is zero".into()));
        }
        let (super_start, super_end) = match self.find_partition("super", 0, 0) {
            Ok(span) => span,
            Err(EdlError::PartitionNotFound(_)) => return Ok(()),
            Err(e) => return Err(e),
        };
        let super_span = Self::partition_span_sectors("super", super_start, super_end)?;
        let header_sectors = LP_METADATA_OFFSET.div_ceil(sector_size);
        if header_sectors > super_span {
            return Ok(());
        }

        let mut head_cursor = Cursor::new(Vec::<u8>::new());
        qdl::firehose_read_storage(
            &mut self.dev,
            &mut head_cursor,
            header_sectors,
            0,
            0,
            super_start,
        )
        .map_err(|e| EdlError::Session(format!("Read super LP geometry failed: {e}")))?;
        let head = head_cursor.into_inner();
        if head.len() < LP_METADATA_OFFSET
            || read_u32_le(&head, LP_GEOMETRY_OFFSET)? != LP_GEOMETRY_MAGIC
        {
            return Ok(());
        }

        let metadata_max_size = read_u32_le(&head, LP_GEOMETRY_OFFSET + 40)? as usize;
        let metadata_slot_count = read_u32_le(&head, LP_GEOMETRY_OFFSET + 44)? as usize;
        let total_bytes = metadata_slot_count
            .checked_mul(2)
            .and_then(|slots| slots.checked_mul(metadata_max_size))
            .and_then(|bytes| bytes.checked_add(LP_METADATA_OFFSET))
            .ok_or_else(|| EdlError::Session("super metadata size overflow".into()))?;
        if total_bytes > LP_MAX_TOTAL_BYTES {
            return Err(EdlError::Session(format!(
                "super LP metadata size {total_bytes} exceeds cap"
            )));
        }
        let total_sectors = total_bytes.div_ceil(sector_size);
        if total_sectors > super_span {
            return Err(EdlError::Session(
                "super LP metadata exceeds super partition span".into(),
            ));
        }

        let mut full_cursor = Cursor::new(Vec::<u8>::new());
        qdl::firehose_read_storage(
            &mut self.dev,
            &mut full_cursor,
            total_sectors,
            0,
            0,
            super_start,
        )
        .map_err(|e| EdlError::Session(format!("Read super LP metadata failed: {e}")))?;
        let mut buf = full_cursor.into_inner();
        if populate_super_slot_b_metadata(&mut buf)? {
            self.write_raw_sectors("super", 0, super_start, &buf)?;
            live_tr!("Flash", "live_flash_slot_b_super_updated");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_cstr(dst: &mut [u8], s: &[u8]) {
        dst.fill(0);
        dst[..s.len()].copy_from_slice(s);
    }

    #[test]
    fn consistent_active_slot_rejects_mixed_luns() {
        assert_eq!(
            consistent_active_slot(&[(0, None), (4, None)]).unwrap(),
            None
        );
        assert_eq!(
            consistent_active_slot(&[(0, None), (1, Some(FlashSlot::B)), (4, Some(FlashSlot::B))])
                .unwrap(),
            Some(FlashSlot::B)
        );
        assert!(
            consistent_active_slot(&[(0, Some(FlashSlot::A)), (4, Some(FlashSlot::B))]).is_err()
        );
    }

    #[test]
    fn crc32_ieee_matches_standard_check_value() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn activate_slot_b_updates_gpt_attributes_type_guids_and_crcs() {
        let sector_size = 4096usize;
        let mut disk = Cursor::new(vec![0u8; sector_size * 64]);
        let mut gpt = gptman::GPT::new_from(&mut disk, sector_size as u64, [0x11; 16]).unwrap();

        let type_a = [0xAA; 16];
        let type_b = [0xBB; 16];
        gpt[1] = gptman::GPTPartitionEntry {
            partition_type_guid: type_a,
            unique_partition_guid: [1; 16],
            starting_lba: 10,
            ending_lba: 19,
            attribute_bits: (3u64 << 48) | (1u64 << 50) | (7u64 << 51) | (1u64 << 54),
            partition_name: "boot_a".into(),
        };
        gpt[2] = gptman::GPTPartitionEntry {
            partition_type_guid: type_b,
            unique_partition_guid: [2; 16],
            starting_lba: 20,
            ending_lba: 29,
            attribute_bits: 0,
            partition_name: "boot_b".into(),
        };
        gpt[3] = gptman::GPTPartitionEntry {
            partition_type_guid: [0xCC; 16],
            unique_partition_guid: [3; 16],
            starting_lba: 30,
            ending_lba: 39,
            attribute_bits: 0,
            partition_name: "super".into(),
        };
        gpt.write_into(&mut disk).unwrap();

        let mut raw = disk.into_inner();
        let mut primary_hdr = raw[sector_size..sector_size * 2].to_vec();
        let backup_lba = read_u64_le(&primary_hdr, 32).unwrap() as usize;
        let entries_start = (read_u64_le(&primary_hdr, 72).unwrap() as usize) * sector_size;
        let num_entries = read_u32_le(&primary_hdr, 80).unwrap();
        let entry_size = read_u32_le(&primary_hdr, 84).unwrap();
        let entries_len = (num_entries as usize) * (entry_size as usize);
        let mut backup_hdr = raw[backup_lba * sector_size..(backup_lba + 1) * sector_size].to_vec();
        let mut entries = raw[entries_start..entries_start + entries_len].to_vec();

        let updated = activate_slot_in_gpt_tables(
            &mut primary_hdr,
            &mut backup_hdr,
            &mut entries,
            num_entries,
            entry_size,
            FlashSlot::B,
            true,
        )
        .unwrap();
        assert!(updated);

        raw[sector_size..sector_size * 2].copy_from_slice(&primary_hdr);
        raw[entries_start..entries_start + entries_len].copy_from_slice(&entries);
        let backup_entry_lba = u64::from_le_bytes(backup_hdr[72..80].try_into().unwrap()) as usize;
        raw[backup_entry_lba * sector_size..backup_entry_lba * sector_size + entries_len]
            .copy_from_slice(&entries);
        raw[backup_lba * sector_size..(backup_lba + 1) * sector_size].copy_from_slice(&backup_hdr);

        let mut verify_cursor = Cursor::new(raw);
        verify_cursor.set_position(sector_size as u64);
        let reparsed = gptman::GPT::read_from(&mut verify_cursor, sector_size as u64).unwrap();
        let mut backup_cursor = Cursor::new(backup_hdr);
        let reparsed_backup = gptman::GPTHeader::read_from(&mut backup_cursor).unwrap();
        assert_eq!(reparsed_backup.backup_lba, 1);
        assert_eq!(reparsed[1].partition_type_guid, type_b);
        assert_eq!(reparsed[2].partition_type_guid, type_a);
        assert_eq!(reparsed[1].attribute_bits & GPT_ATTR_ACTIVE_BIT, 0);
        assert_eq!(
            reparsed[2].attribute_bits & GPT_ATTR_AB_BYTE_MASK,
            GPT_ATTR_SLOT_ACTIVE_BITS
        );
        assert_eq!(reparsed[3].attribute_bits, 0);
    }

    #[test]
    fn switch_slot_bidirectional_and_idempotent_preserves_type_guids() {
        let sector_size = 4096usize;
        let mut disk = Cursor::new(vec![0u8; sector_size * 64]);
        let mut gpt = gptman::GPT::new_from(&mut disk, sector_size as u64, [0x22; 16]).unwrap();

        let type_a = [0xAA; 16];
        let type_b = [0xBB; 16];
        let abl_a = [0x11; 16];
        let abl_b = [0x22; 16];
        gpt[1] = gptman::GPTPartitionEntry {
            partition_type_guid: type_a,
            unique_partition_guid: [1; 16],
            starting_lba: 10,
            ending_lba: 19,
            attribute_bits: (3u64 << 48) | (1u64 << 50) | (7u64 << 51) | (1u64 << 54),
            partition_name: "boot_a".into(),
        };
        gpt[2] = gptman::GPTPartitionEntry {
            partition_type_guid: type_b,
            unique_partition_guid: [2; 16],
            starting_lba: 20,
            ending_lba: 29,
            attribute_bits: 0,
            partition_name: "boot_b".into(),
        };
        gpt[3] = gptman::GPTPartitionEntry {
            partition_type_guid: abl_a,
            unique_partition_guid: [3; 16],
            starting_lba: 30,
            ending_lba: 34,
            attribute_bits: 0,
            partition_name: "abl_a".into(),
        };
        gpt[4] = gptman::GPTPartitionEntry {
            partition_type_guid: abl_b,
            unique_partition_guid: [4; 16],
            starting_lba: 35,
            ending_lba: 39,
            attribute_bits: 0,
            partition_name: "abl_b".into(),
        };
        gpt.write_into(&mut disk).unwrap();

        let mut raw = disk.into_inner();
        let mut primary_hdr = raw[sector_size..sector_size * 2].to_vec();
        let backup_lba = read_u64_le(&primary_hdr, 32).unwrap() as usize;
        let entries_start = (read_u64_le(&primary_hdr, 72).unwrap() as usize) * sector_size;
        let num_entries = read_u32_le(&primary_hdr, 80).unwrap();
        let entry_size = read_u32_le(&primary_hdr, 84).unwrap();
        let entries_len = (num_entries as usize) * (entry_size as usize);
        let mut backup_hdr = raw[backup_lba * sector_size..(backup_lba + 1) * sector_size].to_vec();
        let mut entries = raw[entries_start..entries_start + entries_len].to_vec();

        assert_eq!(
            detect_active_slot_in_gpt_entries(&entries, num_entries, entry_size).unwrap(),
            Some(FlashSlot::A)
        );

        // A -> B (swap_type_guids = true)
        assert!(
            activate_slot_in_gpt_tables(
                &mut primary_hdr,
                &mut backup_hdr,
                &mut entries,
                num_entries,
                entry_size,
                FlashSlot::B,
                true,
            )
            .unwrap()
        );
        assert_eq!(
            detect_active_slot_in_gpt_entries(&entries, num_entries, entry_size).unwrap(),
            Some(FlashSlot::B)
        );

        // Re-run B -> B (detected == Some(B) => swap_type_guids = false)
        assert!(
            activate_slot_in_gpt_tables(
                &mut primary_hdr,
                &mut backup_hdr,
                &mut entries,
                num_entries,
                entry_size,
                FlashSlot::B,
                false,
            )
            .unwrap()
        );
        let off_boot_b = entry_size as usize;
        let off_abl_b = 3 * (entry_size as usize);
        assert_eq!(&entries[off_boot_b..off_boot_b + 16], &type_a);
        assert_eq!(&entries[off_abl_b..off_abl_b + 16], &abl_a);
        assert_eq!(
            detect_active_slot_in_gpt_entries(&entries, num_entries, entry_size).unwrap(),
            Some(FlashSlot::B)
        );

        // B -> A (detected == Some(B) => swap_type_guids = true)
        assert!(
            activate_slot_in_gpt_tables(
                &mut primary_hdr,
                &mut backup_hdr,
                &mut entries,
                num_entries,
                entry_size,
                FlashSlot::A,
                true,
            )
            .unwrap()
        );
        assert_eq!(
            detect_active_slot_in_gpt_entries(&entries, num_entries, entry_size).unwrap(),
            Some(FlashSlot::A)
        );

        raw[sector_size..sector_size * 2].copy_from_slice(&primary_hdr);
        raw[entries_start..entries_start + entries_len].copy_from_slice(&entries);
        let backup_entry_lba = u64::from_le_bytes(backup_hdr[72..80].try_into().unwrap()) as usize;
        raw[backup_entry_lba * sector_size..backup_entry_lba * sector_size + entries_len]
            .copy_from_slice(&entries);
        raw[backup_lba * sector_size..(backup_lba + 1) * sector_size].copy_from_slice(&backup_hdr);

        let mut verify_cursor = Cursor::new(raw);
        verify_cursor.set_position(sector_size as u64);
        let reparsed = gptman::GPT::read_from(&mut verify_cursor, sector_size as u64).unwrap();
        assert_eq!(reparsed[1].partition_type_guid, type_a);
        assert_eq!(reparsed[2].partition_type_guid, type_b);
        assert_eq!(reparsed[3].partition_type_guid, abl_a);
        assert_eq!(reparsed[4].partition_type_guid, abl_b);
        assert_eq!(
            reparsed[1].attribute_bits & GPT_ATTR_AB_BYTE_MASK,
            GPT_ATTR_SLOT_ACTIVE_BITS
        );
        assert_eq!(reparsed[2].attribute_bits & GPT_ATTR_ACTIVE_BIT, 0);
    }

    #[test]
    fn populate_super_slot_b_clones_and_recomputes_checksums() {
        let slot_size = 8192usize;
        let slot_count = 2usize;
        let total = LP_METADATA_OFFSET + slot_count * 2 * slot_size;
        let mut buf = vec![0u8; total];

        // Geometry at 4096.
        buf[LP_GEOMETRY_OFFSET..LP_GEOMETRY_OFFSET + 4]
            .copy_from_slice(&LP_GEOMETRY_MAGIC.to_le_bytes());
        buf[LP_GEOMETRY_OFFSET + 4..LP_GEOMETRY_OFFSET + 8].copy_from_slice(&52u32.to_le_bytes());
        buf[LP_GEOMETRY_OFFSET + 40..LP_GEOMETRY_OFFSET + 44]
            .copy_from_slice(&(slot_size as u32).to_le_bytes());
        buf[LP_GEOMETRY_OFFSET + 44..LP_GEOMETRY_OFFSET + 48]
            .copy_from_slice(&(slot_count as u32).to_le_bytes());

        // Slot 0 header + 2 partitions (system_a with 1 extent, system_b with 0 extents) + 2 groups.
        let s0 = LP_METADATA_OFFSET;
        let header_size = 128usize;
        let part_sz = 52usize;
        let group_sz = 48usize;
        let tables_size = 2 * part_sz + 2 * group_sz;

        buf[s0..s0 + 4].copy_from_slice(&LP_METADATA_HEADER_MAGIC.to_le_bytes());
        buf[s0 + 4..s0 + 6].copy_from_slice(&10u16.to_le_bytes());
        buf[s0 + 8..s0 + 12].copy_from_slice(&(header_size as u32).to_le_bytes());
        buf[s0 + 44..s0 + 48].copy_from_slice(&(tables_size as u32).to_le_bytes());
        // partitions descriptor at 80: offset=0, count=2, entry_size=52
        buf[s0 + 80..s0 + 84].copy_from_slice(&0u32.to_le_bytes());
        buf[s0 + 84..s0 + 88].copy_from_slice(&2u32.to_le_bytes());
        buf[s0 + 88..s0 + 92].copy_from_slice(&(part_sz as u32).to_le_bytes());
        // groups descriptor at 104: offset=104, count=2, entry_size=48
        buf[s0 + 104..s0 + 108].copy_from_slice(&((2 * part_sz) as u32).to_le_bytes());
        buf[s0 + 108..s0 + 112].copy_from_slice(&2u32.to_le_bytes());
        buf[s0 + 112..s0 + 116].copy_from_slice(&(group_sz as u32).to_le_bytes());

        let t0 = s0 + header_size;
        write_cstr(&mut buf[t0..t0 + 36], b"system_a");
        buf[t0 + 44..t0 + 48].copy_from_slice(&1u32.to_le_bytes()); // num_extents = 1
        write_cstr(&mut buf[t0 + part_sz..t0 + part_sz + 36], b"system_b");
        // num_extents = 0
        buf[t0 + part_sz + 44..t0 + part_sz + 48].copy_from_slice(&0u32.to_le_bytes());

        let g0 = t0 + 2 * part_sz;
        write_cstr(&mut buf[g0..g0 + 36], b"qti_a");
        write_cstr(&mut buf[g0 + group_sz..g0 + group_sz + 36], b"qti_b");

        assert!(populate_super_slot_b_metadata(&mut buf).unwrap());

        for slot1_off in [
            LP_METADATA_OFFSET + slot_size,
            LP_METADATA_OFFSET + (slot_count + 1) * slot_size,
        ] {
            let slot1 = &buf[slot1_off..slot1_off + slot_size];
            let tables = &slot1[header_size..header_size + tables_size];
            assert_eq!(cstr_bytes(&tables[0..36]), b"system_b");
            assert_eq!(read_u32_le(tables, 44).unwrap(), 1);
            assert_eq!(cstr_bytes(&tables[part_sz..part_sz + 36]), b"system_a");
            assert_eq!(read_u32_le(tables, part_sz + 44).unwrap(), 0);
            let g = 2 * part_sz;
            assert_eq!(cstr_bytes(&tables[g..g + 36]), b"qti_b");
            assert_eq!(
                cstr_bytes(&tables[g + group_sz..g + group_sz + 36]),
                b"qti_a"
            );

            let expected_tables_hash = ltbox_core::crypto::sha256_bytes(tables);
            assert_eq!(&slot1[48..80], &expected_tables_hash);
            let mut hdr_copy = slot1[..header_size].to_vec();
            hdr_copy[12..44].fill(0);
            let expected_hdr_hash = ltbox_core::crypto::sha256_bytes(&hdr_copy);
            assert_eq!(&slot1[12..44], &expected_hdr_hash);
        }

        // Second run is a no-op because slot 1 already carries active `_b` entries.
        assert!(!populate_super_slot_b_metadata(&mut buf).unwrap());
    }
}
