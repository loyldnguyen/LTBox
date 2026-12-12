//! Rawprogram/patch XML flashing: node planning, the pre-write geometry
//! preflight, LUN capacity bounds and the Firehose transfer itself.

use super::*;
use ltbox_core::{live_debug_tr, live_tr};
use std::collections::{HashMap, HashSet};

/// Parsed before any destructive command; device-side expressions stay verbatim.
struct PatchNodePlan {
    byte_off: u64,
    slot: u8,
    lun: u8,
    size: u64,
    start_sector: String,
    value: String,
}

fn plan_patch_xml(xml_path: &Path) -> Result<Vec<PatchNodePlan>> {
    let xml_content = ltbox_core::xml::read(xml_path)?;
    let doc = ltbox_core::xml::parse(&xml_content).map_err(|e| {
        EdlError::Session(format!("XML parse error in {}: {e}", xml_path.display()))
    })?;
    let mut plans = Vec::new();
    for node in doc.descendants().filter(|node| {
        node.tag_name().name().eq_ignore_ascii_case("patch")
            && node.attribute("filename") == Some("DISK")
    }) {
        let ctx = "<patch>";
        require_destructive_coords(&node, ctx)?;
        plans.push(PatchNodePlan {
            byte_off: parse_xml_attr(&node, "byte_offset", 0, ctx)?,
            lun: parse_xml_attr(&node, "physical_partition_number", 0, ctx)?,
            slot: parse_xml_attr(&node, "slot", 0, ctx)?,
            size: parse_xml_attr(&node, "size_in_bytes", 0, ctx)?,
            start_sector: node.attribute("start_sector").unwrap().to_owned(),
            value: node.attribute("value").unwrap_or("").to_owned(),
        });
    }
    Ok(plans)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WipeErasePlanEntry {
    pub(super) label: String,
    pub(super) lun: u8,
    pub(super) start_sector: String,
    pub(super) num_sectors: usize,
}

impl WipeErasePlanEntry {
    fn log_line(&self) -> String {
        self.log_line_with_template(&tr("log_edl_pre_erase_cmd"))
    }

    fn log_line_with_template(&self, template: &str) -> String {
        format!(
            "[EDL] {}",
            ltbox_core::i18n::format_template(
                template,
                &[
                    ("label", self.label.clone()),
                    ("lun", self.lun.to_string()),
                    ("start", self.start_sector.clone()),
                    ("sectors", self.num_sectors.to_string()),
                ]
            )
        )
    }
}

/// A rawprogram `<program>` node resolved against its image file, with no
/// device I/O. Shared by the preflight and the transfer.
#[derive(Debug, PartialEq, Eq)]
enum ProgramNodePlan {
    /// GPT placeholder or empty entry (qdl CLI `parse_program_cmd`).
    Skip,
    /// The package does not ship the referenced image.
    MissingImage {
        label: String,
        image_path: PathBuf,
    },
    Write(ProgramWrite),
}

#[derive(Debug, PartialEq, Eq)]
struct ProgramWrite {
    label: String,
    image_path: PathBuf,
    lun: u8,
    slot: u8,
    start_sector: String,
    num_sectors: usize,
    /// Byte offset into `image_path`, already bounded by the file length.
    byte_offset: u64,
}

fn plan_program_node(
    node: &roxmltree::Node<'_, '_>,
    xml_dir: &Path,
    sector_size: u64,
) -> Result<ProgramNodePlan> {
    let label = node.attribute("label").unwrap_or("").trim().to_string();
    let filename = node.attribute("filename").unwrap_or("").trim();
    let ctx = format!("<program label={label}>");
    let num_sectors: usize = parse_xml_attr(node, "num_partition_sectors", 0usize, &ctx)?;
    if filename.is_empty() || num_sectors == 0 {
        return Ok(ProgramNodePlan::Skip);
    }

    require_destructive_coords(node, &ctx)?;
    let lun: u8 = parse_xml_attr(node, "physical_partition_number", 0u8, &ctx)?;
    let slot: u8 = parse_xml_attr(node, "slot", 0u8, &ctx)?;
    let start_sector = node.attribute("start_sector").unwrap_or("0").to_string();
    let file_sector_offset: u64 = parse_xml_attr(node, "file_sector_offset", 0u64, &ctx)?;

    let image_path = ltbox_core::safe_path::safe_join(xml_dir, filename)
        .map_err(|e| EdlError::Session(e.to_string()))?;
    if !image_path.exists() {
        return Ok(ProgramNodePlan::MissingImage { label, image_path });
    }
    // The transfer zero-pads to `num_sectors`, so an empty file would zero the
    // whole partition and a directory would fail mid-flash. Refuse both now.
    let file_len = {
        let meta = std::fs::metadata(&image_path)?;
        if !meta.is_file() {
            return Err(EdlError::Session(format!(
                "{ctx}: {} is not a regular file",
                image_path.display()
            )));
        }
        meta.len()
    };
    if file_len == 0 {
        return Err(EdlError::Session(format!(
            "{ctx}: {} is empty; refusing to write {num_sectors} zero-filled sectors",
            image_path.display()
        )));
    }

    let mut byte_offset = 0;
    if file_sector_offset > 0 {
        // Untrusted XML: a wrapped product would flash the wrong region of the
        // image, and an offset past EOF would feed Firehose stale data.
        byte_offset = sector_size.checked_mul(file_sector_offset).ok_or_else(|| {
            EdlError::Session(format!(
                "{ctx}: file_sector_offset {file_sector_offset} \
                     × sector_size {sector_size} overflows u64"
            ))
        })?;
        if byte_offset >= file_len {
            return Err(EdlError::Session(format!(
                "{ctx}: file_sector_offset {file_sector_offset} \
                 (byte offset {byte_offset}) >= image length {file_len} \
                 for {}",
                image_path.display(),
            )));
        }
    }

    Ok(ProgramNodePlan::Write(ProgramWrite {
        label,
        image_path,
        lun,
        slot,
        start_sector,
        num_sectors,
        byte_offset,
    }))
}

#[derive(Debug, PartialEq, Eq)]
struct EraseNodePlan {
    lun: u8,
    start_sector: String,
    num_sectors: usize,
    efisp: bool,
}

/// A rawprogram `<erase>` node's coordinates, or `None` for an empty erase.
fn plan_erase_node(node: &roxmltree::Node<'_, '_>) -> Result<Option<EraseNodePlan>> {
    let ctx = "<erase>";
    let num_sectors: usize = parse_xml_attr(node, "num_partition_sectors", 0usize, ctx)?;
    if num_sectors == 0 {
        return Ok(None);
    }
    require_destructive_coords(node, ctx)?;
    let lun: u8 = parse_xml_attr(node, "physical_partition_number", 0u8, ctx)?;
    Ok(Some(EraseNodePlan {
        lun,
        start_sector: node.attribute("start_sector").unwrap_or("0").to_string(),
        num_sectors,
        efisp: node
            .attribute("label")
            .is_some_and(|label| label.trim() == "efisp"),
    }))
}

#[derive(Debug)]
struct ProtectedRange {
    lun: u8,
    start: u64,
    num_sectors: u64,
    label: String,
}

fn ranges_overlap(start: u64, num: u64, other_start: u64, other_num: u64) -> Result<bool> {
    let end = start
        .checked_add(num)
        .ok_or_else(|| EdlError::Session("sector range overflow".into()))?;
    let other_end = other_start
        .checked_add(other_num)
        .ok_or_else(|| EdlError::Session("sector range overflow".into()))?;
    Ok(num != 0 && other_num != 0 && start < other_end && other_start < end)
}

fn collect_protected_ranges(program_xmls: &[PathBuf]) -> Result<Vec<ProtectedRange>> {
    let mut ranges = Vec::new();
    for path in program_xmls {
        let content = ltbox_core::xml::read(path)?;
        let doc = ltbox_core::xml::parse(&content).map_err(|e| {
            EdlError::Session(format!("XML parse error in {}: {e}", path.display()))
        })?;
        for node in doc
            .descendants()
            .filter(|n| n.tag_name().name().eq_ignore_ascii_case("program"))
        {
            let label = node.attribute("label").unwrap_or("").trim();
            if !EdlSession::keep_data_skip_labels(label) {
                continue;
            }
            let Ok(start) = node
                .attribute("start_sector")
                .unwrap_or("")
                .trim()
                .parse::<u64>()
            else {
                continue;
            };
            require_destructive_coords(&node, "<program>")?;
            let lun = parse_xml_attr(&node, "physical_partition_number", 0u8, "<program>")?;
            let num_sectors = parse_xml_attr(&node, "num_partition_sectors", 0u64, "<program>")?;
            ranges_overlap(start, num_sectors, start, num_sectors)?;
            ranges.push(ProtectedRange {
                lun,
                start,
                num_sectors,
                label: label.to_string(),
            });
        }
    }
    Ok(ranges)
}

fn keep_data_erase_label<'a>(
    node: &'a roxmltree::Node<'_, '_>,
    wipe: bool,
    ranges: &'a [ProtectedRange],
) -> Result<Option<String>> {
    if wipe {
        return Ok(None);
    }
    let label = node.attribute("label").unwrap_or("").trim();
    if EdlSession::keep_data_skip_labels(label) {
        return Ok(Some(label.to_string()));
    }
    let Ok(start) = node
        .attribute("start_sector")
        .unwrap_or("")
        .trim()
        .parse::<u64>()
    else {
        return Ok(None);
    };
    let Some(plan) = plan_erase_node(node)? else {
        return Ok(None);
    };
    for range in ranges.iter().filter(|range| range.lun == plan.lun) {
        if ranges_overlap(
            start,
            plan.num_sectors as u64,
            range.start,
            range.num_sectors,
        )? {
            return Ok(Some(if label.is_empty() {
                range.label.clone()
            } else {
                label.to_string()
            }));
        }
    }
    Ok(None)
}

/// Parse an XML attribute: absent → `default`; malformed → `EdlError::Session`.
/// Defaulting a malformed value would let a corrupt XML steer a flash at
/// sector 0 or skip a real partition.
fn parse_xml_attr<T>(
    node: &roxmltree::Node<'_, '_>,
    attr: &str,
    default: T,
    context: &str,
) -> Result<T>
where
    T: std::str::FromStr,
    <T as std::str::FromStr>::Err: std::fmt::Display,
{
    match node.attribute(attr) {
        None => Ok(default),
        Some(raw) => raw
            .trim()
            .parse::<T>()
            .map_err(|e| EdlError::Session(format!("{context}: invalid {attr}='{raw}': {e}"))),
    }
}

/// Refuse a destructive node (`<program>`, `<erase>`, DISK `<patch>`) without
/// `physical_partition_number` or `start_sector`: defaulting to 0 would write
/// the primary GPT. Presence-only, as `start_sector` may be a formula
/// (`NUM_DISK_SECTORS-33.`).
fn require_destructive_coords(node: &roxmltree::Node<'_, '_>, context: &str) -> Result<()> {
    for attr in ["physical_partition_number", "start_sector"] {
        if node.attribute(attr).is_none() {
            return Err(EdlError::Session(format!(
                "{context}: missing required {attr} on a destructive node"
            )));
        }
    }
    Ok(())
}

/// Bound one destructive rawprogram node against the target LUN's capacity.
///
/// `num_partition_sectors` is untrusted, and qdl zero-pads a short image up to
/// it, so an inflated count zeroes whatever follows. The XML may be rewriting
/// the GPT, so the disk size is the only bound that stays valid. A decimal
/// `start_sector` is checked end to end; a device-side expression
/// (`NUM_DISK_SECTORS-33.`) only has its count checked.
fn ensure_node_within_lun(
    ctx: &str,
    lun: u8,
    start_sector: &str,
    num_sectors: usize,
    lun_sectors: u64,
) -> Result<()> {
    let num = u64::try_from(num_sectors)
        .map_err(|_| EdlError::Session(format!("{ctx}: num_partition_sectors exceeds u64")))?;
    if num > lun_sectors {
        return Err(EdlError::Session(format!(
            "{ctx}: {num} sectors requested but LUN {lun} holds only {lun_sectors}"
        )));
    }
    if let Ok(start) = start_sector.trim().parse::<u64>() {
        let end = start.checked_add(num).ok_or_else(|| {
            EdlError::Session(format!(
                "{ctx}: start_sector {start} + {num} sectors overflows u64"
            ))
        })?;
        if end > lun_sectors {
            return Err(EdlError::Session(format!(
                "{ctx}: sectors {start}..{end} run past the end of LUN {lun} ({lun_sectors} sectors)"
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct SlotTarget {
    label: String,
    lun: u8,
    start_sector: String,
    num_sectors: usize,
}

#[derive(Debug, Default)]
struct SlotBRemap {
    explicit_b_bases: HashSet<String>,
    b_targets: HashMap<String, SlotTarget>,
}

fn strip_slot_a(label: &str) -> Option<&str> {
    label
        .strip_suffix("_a")
        .or_else(|| label.strip_suffix("_A"))
}

fn strip_slot_b(label: &str) -> Option<&str> {
    label
        .strip_suffix("_b")
        .or_else(|| label.strip_suffix("_B"))
}

impl SlotBRemap {
    fn from_xmls(program_xmls: &[PathBuf]) -> Result<Self> {
        let mut out = Self::default();
        for xml_path in program_xmls {
            let xml_content = ltbox_core::xml::read(xml_path)?;
            let doc = ltbox_core::xml::parse(&xml_content).map_err(|e| {
                EdlError::Session(format!("XML parse error in {}: {e}", xml_path.display()))
            })?;
            for node in doc
                .descendants()
                .filter(|node| node.tag_name().name().eq_ignore_ascii_case("program"))
            {
                let label = node.attribute("label").unwrap_or("").trim();
                let Some(base) = strip_slot_b(label) else {
                    continue;
                };
                if base.is_empty() {
                    continue;
                }
                let ctx = format!("{} <program label={label}>", xml_path.display());
                let num_sectors: usize =
                    parse_xml_attr(&node, "num_partition_sectors", 0usize, &ctx)?;
                if num_sectors == 0 {
                    continue;
                }
                if node.attribute("physical_partition_number").is_none()
                    || node.attribute("start_sector").is_none()
                {
                    continue;
                }
                let lun: u8 = parse_xml_attr(&node, "physical_partition_number", 0u8, &ctx)?;
                let start_sector = node
                    .attribute("start_sector")
                    .unwrap_or("0")
                    .trim()
                    .to_string();
                let base_lower = base.to_ascii_lowercase();
                out.b_targets
                    .entry(base_lower.clone())
                    .or_insert(SlotTarget {
                        label: label.to_string(),
                        lun,
                        start_sector,
                        num_sectors,
                    });
                let filename = node.attribute("filename").unwrap_or("").trim();
                if !filename.is_empty() {
                    out.explicit_b_bases.insert(base_lower);
                }
            }
        }
        Ok(out)
    }

    fn populate_gpt_fallbacks(
        &mut self,
        session: &mut EdlSession,
        program_xmls: &[PathBuf],
        sector_size: u64,
    ) -> Result<()> {
        for xml_path in program_xmls {
            let xml_content = ltbox_core::xml::read(xml_path)?;
            let doc = ltbox_core::xml::parse(&xml_content).map_err(|e| {
                EdlError::Session(format!("XML parse error in {}: {e}", xml_path.display()))
            })?;
            let xml_dir = xml_path.parent().unwrap_or(Path::new("."));
            for node in doc
                .descendants()
                .filter(|node| node.tag_name().name().eq_ignore_ascii_case("program"))
            {
                let ProgramNodePlan::Write(write) = plan_program_node(&node, xml_dir, sector_size)?
                else {
                    continue;
                };
                let Some(base) = strip_slot_a(&write.label) else {
                    continue;
                };
                let base_lower = base.to_ascii_lowercase();
                if self.explicit_b_bases.contains(&base_lower)
                    || self.b_targets.contains_key(&base_lower)
                {
                    continue;
                }
                let b_label = format!("{base}_b");
                let primary_lun = if write.lun == 1 {
                    2
                } else {
                    ltbox_core::partition_lun::lun_for_partition(&b_label).unwrap_or(write.lun)
                };
                let (found_lun, (start, end)) =
                    match session.find_partition(&b_label, 0, primary_lun) {
                        Ok(span) => (primary_lun, span),
                        Err(EdlError::PartitionNotFound(_)) if primary_lun != write.lun => {
                            let span = session.find_partition(&b_label, 0, write.lun)?;
                            (write.lun, span)
                        }
                        Err(e) => return Err(e),
                    };
                let span = EdlSession::partition_span_sectors(&b_label, start, end)?;
                self.b_targets.insert(
                    base_lower,
                    SlotTarget {
                        label: b_label,
                        lun: found_lun,
                        start_sector: start.to_string(),
                        num_sectors: span,
                    },
                );
            }
        }
        Ok(())
    }

    fn resolve_write(
        &self,
        mut write: ProgramWrite,
        target_slot: FlashSlot,
        sector_size: u64,
    ) -> Result<Option<ProgramWrite>> {
        if target_slot == FlashSlot::A {
            return Ok(Some(write));
        }
        let Some(base) = strip_slot_a(&write.label) else {
            return Ok(Some(write));
        };
        let base_lower = base.to_ascii_lowercase();
        if self.explicit_b_bases.contains(&base_lower) {
            return Ok(None);
        }
        let target = self.b_targets.get(&base_lower).ok_or_else(|| {
            EdlError::Session(format!("slot_b target missing for {}", write.label))
        })?;
        let file_len = std::fs::metadata(&write.image_path)?.len();
        let remaining_bytes = file_len.saturating_sub(write.byte_offset);
        let needed_sectors = if sector_size == 0 {
            write.num_sectors as u64
        } else {
            remaining_bytes
                .div_ceil(sector_size)
                .min(write.num_sectors as u64)
        };
        if needed_sectors > target.num_sectors as u64 {
            return Err(EdlError::Session(format!(
                "slot_b partition {} ({} sectors) is smaller than image ({} sectors)",
                target.label, target.num_sectors, needed_sectors
            )));
        }
        write.label = target.label.clone();
        write.lun = target.lun;
        write.start_sector = target.start_sector.clone();
        write.num_sectors = write.num_sectors.min(target.num_sectors);
        Ok(Some(write))
    }
}

impl EdlSession {
    /// Memoised [`Self::physical_lun_sector_count`] for the rawprogram bounds
    /// check; probed once per LUN. `None` (no readable GPT header) skips the
    /// bound: a blank or corrupted device is when EDL flashing is the only way back.
    fn lun_sector_count_for_guard(&mut self, lun: u8) -> Option<u64> {
        if let Some(cached) = self.lun_sectors.get(&lun) {
            return *cached;
        }
        let probed = self.physical_lun_sector_count(lun).ok();
        self.lun_sectors.insert(lun, probed);
        probed
    }

    /// Apply [`ensure_node_within_lun`] when the LUN capacity is knowable.
    fn guard_node_within_lun(
        &mut self,
        ctx: &str,
        lun: u8,
        start_sector: &str,
        num_sectors: usize,
    ) -> Result<()> {
        match self.lun_sector_count_for_guard(lun) {
            Some(total) => ensure_node_within_lun(ctx, lun, start_sector, num_sectors, total),
            None => Ok(()),
        }
    }

    /// Erased on wipe=true. frp is controlled separately via `erase_frp`.
    const WIPE_ERASE_BASES: &'static [&'static str] = &["userdata", "metadata"];

    /// Erased only when the user opts into erasing FRP.
    const FRP_ERASE_BASES: &'static [&'static str] = &["frp"];

    /// Skipped on wipe=false.
    const KEEP_DATA_SKIP_BASES: &'static [&'static str] = &["userdata", "metadata"];

    /// Match `label` against bases, with or without `_a`/`_b` suffix.
    fn label_matches_base(label: &str, bases: &[&str]) -> bool {
        let l = label.to_ascii_lowercase();
        bases
            .iter()
            .any(|b| l == *b || l.starts_with(&format!("{b}_")))
    }

    fn wipe_labels(label: &str) -> bool {
        Self::label_matches_base(label, Self::WIPE_ERASE_BASES)
    }

    fn frp_labels(label: &str) -> bool {
        Self::label_matches_base(label, Self::FRP_ERASE_BASES)
    }

    fn keep_data_skip_labels(label: &str) -> bool {
        Self::label_matches_base(label, Self::KEEP_DATA_SKIP_BASES)
    }

    fn is_split_super_image(filename: &str) -> bool {
        Path::new(filename).file_name().is_some_and(|name| {
            let name = name.to_string_lossy().to_ascii_lowercase();
            name.starts_with("super_") && name.ends_with(".img")
        })
    }

    /// Require every referenced split-super image before any device mutation.
    /// Other missing images are logged and skipped by `flash_program_node`.
    fn preflight_rawprogram_super_images(program_xmls: &[PathBuf]) -> Result<()> {
        for xml_path in program_xmls {
            let xml_content = ltbox_core::xml::read(xml_path)?;
            let doc = ltbox_core::xml::parse(&xml_content).map_err(|e| {
                EdlError::Session(format!("XML parse error in {}: {e}", xml_path.display()))
            })?;
            let xml_dir = xml_path.parent().unwrap_or(Path::new("."));

            for node in doc
                .descendants()
                .filter(|node| node.tag_name().name().eq_ignore_ascii_case("program"))
            {
                let filename = node.attribute("filename").unwrap_or("").trim();
                if filename.is_empty() || !Self::is_split_super_image(filename) {
                    continue;
                }

                let label = node.attribute("label").unwrap_or("").trim();
                let ctx = format!("{} <program label={label}>", xml_path.display());
                let num_sectors: usize =
                    parse_xml_attr(&node, "num_partition_sectors", 0usize, &ctx)?;
                if num_sectors == 0 {
                    continue;
                }

                let image_path =
                    ltbox_core::safe_path::safe_join(xml_dir, filename).map_err(|e| {
                        EdlError::Session(format!(
                            "invalid split-super image reference `{filename}` in {}: {e}",
                            xml_path.display()
                        ))
                    })?;
                if !image_path.exists() {
                    return Err(EdlError::Session(format!(
                        "required split-super image is missing: {} (referenced by {})",
                        image_path.display(),
                        xml_path.display()
                    )));
                }
            }
        }
        Ok(())
    }

    /// Flash rawprograms, then apply patches. `wipe=true` first erases
    /// userdata/metadata (and slot variants); `wipe=false` skips those
    /// `<program>` nodes and any `<erase>` overlapping them.
    pub fn flash_rawprogram_with_wipe(
        &mut self,
        program_xmls: &[PathBuf],
        patch_xmls: &[PathBuf],
        wipe: bool,
    ) -> Result<()> {
        self.flash_rawprogram_with_options(program_xmls, patch_xmls, wipe, false, FlashSlot::A)
    }

    /// Flash rawprograms with explicit user-data mode, optional FRP erase, and
    /// target A/B slot selection (`FlashSlot::A` or `FlashSlot::B`).
    pub fn flash_rawprogram_with_options(
        &mut self,
        program_xmls: &[PathBuf],
        patch_xmls: &[PathBuf],
        wipe: bool,
        erase_frp: bool,
        target_slot: FlashSlot,
    ) -> Result<()> {
        let patch_plans = patch_xmls
            .iter()
            .map(|path| plan_patch_xml(path))
            .collect::<Result<Vec<_>>>()?;
        Self::preflight_rawprogram_super_images(program_xmls)?;
        let protected_ranges = if wipe {
            Vec::new()
        } else {
            collect_protected_ranges(program_xmls)?
        };
        let sector_size = self.dev.fh_config().storage_sector_size as u64;
        let remap = if target_slot == FlashSlot::B {
            let mut r = SlotBRemap::from_xmls(program_xmls)?;
            r.populate_gpt_fallbacks(self, program_xmls, sector_size)?;
            r
        } else {
            SlotBRemap::default()
        };
        let pre_erase_plan = Self::collect_pre_erase_plan(program_xmls, wipe, erase_frp)?;
        self.preflight_rawprogram_nodes(
            program_xmls,
            !wipe,
            erase_frp,
            &pre_erase_plan,
            &protected_ranges,
            target_slot,
            &remap,
        )?;
        register_flash_bytes(self.rawprogram_transfer_bytes(
            program_xmls,
            wipe,
            erase_frp,
            target_slot,
            &remap,
        )?);

        if wipe {
            live_tr!("Flash", "log_flash_wipe_enabled");
        } else {
            live_tr!("Flash", "log_flash_wipe_disabled");
        }
        if erase_frp {
            live_tr!("Flash", "log_flash_frp_erase_enabled");
        }
        if !pre_erase_plan.is_empty() {
            self.execute_pre_erase_plan(&pre_erase_plan)?;
        }

        let mut flashed_super = false;
        let mut touched_luns: Vec<u8> = Vec::new();
        for xml_path in program_xmls {
            live_tr!("EDL", "log_edl_flash_cmd", path = xml_path.display());
            let (xml_super, xml_luns) = self.flash_one_rawprogram(
                xml_path,
                wipe,
                erase_frp,
                &protected_ranges,
                target_slot,
                &remap,
            )?;
            flashed_super |= xml_super;
            touched_luns.extend(xml_luns);
        }
        for (xml_path, plans) in patch_xmls.iter().zip(&patch_plans) {
            // File name only; the firmware folder is already known.
            let display_name = xml_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| xml_path.display().to_string());
            live_tr!("EDL", "log_edl_patch_xml_cmd", path = display_name);
            self.apply_patch_plans(plans)?;
        }

        let frp_erased_in_pre_erase = pre_erase_plan
            .iter()
            .any(|entry| Self::frp_labels(&entry.label));
        if erase_frp && !frp_erased_in_pre_erase {
            let frp_lun = ltbox_core::partition_lun::lun_for_partition("frp").unwrap_or(0);
            self.erase_partition_by_name("frp", 0, frp_lun)?;
        }

        if target_slot == FlashSlot::B {
            if !touched_luns.contains(&0) {
                touched_luns.push(0);
            }
            if !touched_luns.contains(&4) {
                touched_luns.push(4);
            }
            self.activate_gpt_slot_b_for_luns(&touched_luns)?;
            if flashed_super {
                self.populate_super_slot_b_on_device()?;
            }
        }
        Ok(())
    }

    /// Flash every `<program>` / `<erase>` node as listed, then apply patch
    /// XMLs, with no keep-data skip and no pre-erase. Like a stock Lenovo
    /// script, the data outcome is decided by which rawprogram was selected
    /// (`save_persist` vs `write_persist`). For a keep/wipe policy use
    /// [`Self::flash_rawprogram_with_wipe`].
    pub fn flash_rawprogram_verbatim(
        &mut self,
        program_xmls: &[PathBuf],
        patch_xmls: &[PathBuf],
    ) -> Result<()> {
        let patch_plans = patch_xmls
            .iter()
            .map(|path| plan_patch_xml(path))
            .collect::<Result<Vec<_>>>()?;
        Self::preflight_rawprogram_super_images(program_xmls)?;
        let remap = SlotBRemap::default();
        self.preflight_rawprogram_nodes(
            program_xmls,
            false,
            false,
            &[],
            &[],
            FlashSlot::A,
            &remap,
        )?;
        register_flash_bytes(self.rawprogram_transfer_bytes(
            program_xmls,
            true,
            false,
            FlashSlot::A,
            &remap,
        )?);

        for xml_path in program_xmls {
            live_tr!("EDL", "log_edl_flash_cmd", path = xml_path.display());
            // `wipe = true` only disables the keep-data skip; no pre-erase runs.
            self.flash_one_rawprogram(xml_path, true, false, &[], FlashSlot::A, &remap)?;
        }
        for (xml_path, plans) in patch_xmls.iter().zip(&patch_plans) {
            let display_name = xml_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| xml_path.display().to_string());
            live_tr!("EDL", "log_edl_patch_xml_cmd", path = display_name);
            self.apply_patch_plans(plans)?;
        }
        Ok(())
    }

    /// Total padded bytes the rawprogram pass will write, registered up front
    /// so the progress denominator stays stable.
    fn rawprogram_transfer_bytes(
        &self,
        program_xmls: &[PathBuf],
        wipe: bool,
        erase_frp: bool,
        target_slot: FlashSlot,
        remap: &SlotBRemap,
    ) -> Result<u64> {
        let sector_size = self.dev.fh_config().storage_sector_size;
        let mut total = 0u64;
        for xml_path in program_xmls {
            let xml_content = ltbox_core::xml::read(xml_path)?;
            let doc = ltbox_core::xml::parse(&xml_content).map_err(|e| {
                EdlError::Session(format!("XML parse error in {}: {e}", xml_path.display()))
            })?;
            let xml_dir = xml_path.parent().unwrap_or(Path::new("."));
            for node in doc
                .descendants()
                .filter(|node| node.tag_name().name().eq_ignore_ascii_case("program"))
            {
                let label = node.attribute("label").unwrap_or("").trim();
                if (!wipe && Self::keep_data_skip_labels(label))
                    || (erase_frp && Self::frp_labels(label))
                {
                    continue;
                }
                let ProgramNodePlan::Write(write) =
                    plan_program_node(&node, xml_dir, sector_size as u64)?
                else {
                    continue;
                };
                let Some(write) = remap.resolve_write(write, target_slot, sector_size as u64)?
                else {
                    continue;
                };
                total =
                    total.saturating_add(padded_transfer_bytes(write.num_sectors, sector_size)?);
            }
        }
        Ok(total)
    }

    /// Erase every entry in `plan` using XML-reported coordinates.
    fn execute_pre_erase_plan(&mut self, plan: &[WipeErasePlanEntry]) -> Result<()> {
        for entry in plan {
            // The pre-erase takes the same untrusted XML geometry as the
            // `<program>` pass, so it gets the same capacity bound.
            let ctx = format!("<program label={}> pre-erase", entry.label);
            self.guard_node_within_lun(&ctx, entry.lun, &entry.start_sector, entry.num_sectors)?;
            ltbox_core::live!("{}", entry.log_line());
            send_firehose_erase(
                &mut self.dev,
                entry.num_sectors,
                entry.lun,
                &entry.start_sector,
            )
            .map_err(|e| EdlError::Session(format!("Erase {} failed: {e}", entry.label)))?;
        }
        Ok(())
    }

    pub(super) fn collect_pre_erase_plan(
        program_xmls: &[PathBuf],
        wipe: bool,
        erase_frp: bool,
    ) -> Result<Vec<WipeErasePlanEntry>> {
        if !wipe && !erase_frp {
            return Ok(Vec::new());
        }
        let mut plan = Vec::new();
        for xml_path in program_xmls {
            let xml_content = ltbox_core::xml::read(xml_path)?;
            let doc = ltbox_core::xml::parse(&xml_content).map_err(|e| {
                EdlError::Session(format!("XML parse error in {}: {e}", xml_path.display()))
            })?;
            for node in doc.descendants() {
                if !node.tag_name().name().eq_ignore_ascii_case("program") {
                    continue;
                }
                let label = node.attribute("label").unwrap_or("").trim();
                let matches =
                    (wipe && Self::wipe_labels(label)) || (erase_frp && Self::frp_labels(label));
                if !matches {
                    continue;
                }
                let ctx = format!("{} <program label={label}>", xml_path.display());
                let num_sectors: usize =
                    parse_xml_attr(&node, "num_partition_sectors", 0usize, &ctx)?;
                if num_sectors == 0 {
                    continue;
                }
                // A missing LUN or start would default to LUN 0 / LBA 0 (primary GPT).
                require_destructive_coords(&node, &ctx)?;
                let lun: u8 = parse_xml_attr(&node, "physical_partition_number", 0u8, &ctx)?;
                let start_sector = node.attribute("start_sector").unwrap_or("0");
                plan.push(WipeErasePlanEntry {
                    label: label.to_string(),
                    lun,
                    start_sector: start_sector.to_string(),
                    num_sectors,
                });
            }
        }
        Ok(plan)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn collect_wipe_erase_plan(
        program_xmls: &[PathBuf],
    ) -> Result<Vec<WipeErasePlanEntry>> {
        Self::collect_pre_erase_plan(program_xmls, true, false)
    }

    fn flash_one_rawprogram(
        &mut self,
        xml_path: &Path,
        wipe: bool,
        erase_frp: bool,
        protected_ranges: &[ProtectedRange],
        target_slot: FlashSlot,
        remap: &SlotBRemap,
    ) -> Result<(bool, Vec<u8>)> {
        let xml_content = ltbox_core::xml::read(xml_path)?;
        let doc = ltbox_core::xml::parse(&xml_content).map_err(|e| {
            EdlError::Session(format!("XML parse error in {}: {e}", xml_path.display()))
        })?;
        let xml_dir = xml_path.parent().unwrap_or(Path::new("."));
        let sector_size = self.dev.fh_config().storage_sector_size as u64;
        let mut flashed_super = false;
        let mut touched_luns = Vec::new();

        for node in doc.descendants() {
            match node.tag_name().name().to_lowercase().as_str() {
                "program" => {
                    let label = node.attribute("label").unwrap_or("").trim();
                    // Keep-data: skip userdata/metadata entries.
                    if !wipe && Self::keep_data_skip_labels(label) {
                        live_tr!("EDL", "log_edl_skip_keep_data", label = label);
                        continue;
                    }
                    if erase_frp && Self::frp_labels(label) {
                        continue;
                    }
                    let write = match plan_program_node(&node, xml_dir, sector_size)? {
                        ProgramNodePlan::Skip => continue,
                        ProgramNodePlan::MissingImage { label, image_path } => {
                            live_tr!(
                                "EDL",
                                "log_edl_skip_image_missing",
                                label = label,
                                path = image_path.display()
                            );
                            continue;
                        }
                        ProgramNodePlan::Write(write) => write,
                    };
                    let Some(write) = remap.resolve_write(write, target_slot, sector_size)? else {
                        continue;
                    };
                    if write.label.eq_ignore_ascii_case("super") {
                        flashed_super = true;
                    }
                    if !touched_luns.contains(&write.lun) {
                        touched_luns.push(write.lun);
                    }
                    self.flash_program_write(write)?;
                }
                "erase" => {
                    if let Some(label) = keep_data_erase_label(&node, wipe, protected_ranges)? {
                        live_tr!("EDL", "log_edl_skip_keep_data", label = label);
                        continue;
                    }
                    self.erase_program_node(&node)?;
                }
                _ => continue,
            }
        }
        Ok((flashed_super, touched_luns))
    }

    /// Resolve and bound every node a rawprogram pass will touch before the
    /// first write, so a bad node in a later XML cannot abort a half-written
    /// flash. The transfer runs the same planners, so the two cannot drift.
    #[allow(clippy::too_many_arguments)]
    fn preflight_rawprogram_nodes(
        &mut self,
        program_xmls: &[PathBuf],
        skip_keep_data: bool,
        skip_frp_writes: bool,
        pre_erase_plan: &[WipeErasePlanEntry],
        protected_ranges: &[ProtectedRange],
        target_slot: FlashSlot,
        remap: &SlotBRemap,
    ) -> Result<()> {
        let sector_size = self.dev.fh_config().storage_sector_size as u64;
        for xml_path in program_xmls {
            let xml_content = ltbox_core::xml::read(xml_path)?;
            let doc = ltbox_core::xml::parse(&xml_content).map_err(|e| {
                EdlError::Session(format!("XML parse error in {}: {e}", xml_path.display()))
            })?;
            let xml_dir = xml_path.parent().unwrap_or(Path::new("."));
            for node in doc.descendants() {
                match node.tag_name().name().to_lowercase().as_str() {
                    "program" => {
                        let label = node.attribute("label").unwrap_or("").trim();
                        if (skip_keep_data && Self::keep_data_skip_labels(label))
                            || (skip_frp_writes && Self::frp_labels(label))
                        {
                            continue;
                        }
                        if let ProgramNodePlan::Write(write) =
                            plan_program_node(&node, xml_dir, sector_size)?
                            && let Some(write) =
                                remap.resolve_write(write, target_slot, sector_size)?
                        {
                            let ctx =
                                format!("{} <program label={}>", xml_path.display(), write.label);
                            self.guard_node_within_lun(
                                &ctx,
                                write.lun,
                                &write.start_sector,
                                write.num_sectors,
                            )?;
                        }
                    }
                    "erase" => {
                        if keep_data_erase_label(&node, !skip_keep_data, protected_ranges)?
                            .is_some()
                        {
                            continue;
                        }
                        if let Some(erase) = plan_erase_node(&node)? {
                            let ctx = format!("{} <erase>", xml_path.display());
                            self.guard_node_within_lun(
                                &ctx,
                                erase.lun,
                                &erase.start_sector,
                                erase.num_sectors,
                            )?;
                        }
                    }
                    _ => {}
                }
            }
        }
        for entry in pre_erase_plan {
            let ctx = format!("<program label={}> pre-erase", entry.label);
            self.guard_node_within_lun(&ctx, entry.lun, &entry.start_sector, entry.num_sectors)?;
        }
        Ok(())
    }

    fn flash_program_write(&mut self, write: ProgramWrite) -> Result<()> {
        let ProgramWrite {
            label,
            image_path,
            lun,
            slot,
            start_sector,
            num_sectors,
            byte_offset,
        } = write;
        let ctx = format!("<program label={label}>");

        let mut file = std::fs::File::open(&image_path)?;
        if byte_offset > 0 {
            file.seek(SeekFrom::Start(byte_offset))?;
        }

        live_tr!(
            "EDL",
            "log_edl_flash_program_cmd",
            label = label,
            image = image_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(""),
            lun = lun,
            start = start_sector,
            sectors = num_sectors
        );

        self.guard_node_within_lun(&ctx, lun, &start_sector, num_sectors)?;

        let transfer_bytes =
            padded_transfer_bytes(num_sectors, self.dev.fh_config().storage_sector_size)?;
        begin_partition_progress(&label, transfer_bytes, false);
        let mut last_percent: Option<u8> = None;
        qdl::firehose_program_storage_with_progress(
            &mut self.dev,
            &mut file,
            &label,
            num_sectors,
            slot,
            lun,
            &start_sector,
            |completed, total| update_flash_progress(&mut last_percent, &label, completed, total),
        )
        .map_err(|e| EdlError::Session(format!("Program {label} failed: {e}")))?;
        Ok(())
    }

    pub(super) fn erase_program_node(&mut self, node: &roxmltree::Node<'_, '_>) -> Result<()> {
        let Some(EraseNodePlan {
            lun,
            start_sector,
            num_sectors,
            efisp,
        }) = plan_erase_node(node)?
        else {
            return Ok(());
        };

        self.guard_node_within_lun("<erase>", lun, &start_sector, num_sectors)?;

        // Named EFISP erases are zero-programmed (see `erase_partition_at`).
        if efisp {
            return self.erase_partition_at("efisp", lun, &start_sector, num_sectors);
        }

        live_tr!(
            "EDL",
            "log_edl_erase_lun_cmd",
            lun = lun,
            start = start_sector,
            sectors = num_sectors
        );
        send_firehose_erase(&mut self.dev, num_sectors, lun, &start_sector)
            .map_err(|e| EdlError::Session(format!("Erase failed: {e}")))?;
        Ok(())
    }

    fn apply_patch_plans(&mut self, plans: &[PatchNodePlan]) -> Result<()> {
        for PatchNodePlan {
            byte_off,
            slot,
            lun,
            size,
            start_sector,
            value,
        } in plans
        {
            live_debug_tr!(
                "EDL",
                "log_edl_patch_lun_cmd",
                lun = lun,
                start = start_sector,
                offset = byte_off,
                bytes = size,
                value = value
            );
            qdl::firehose_patch(
                &mut self.dev,
                *byte_off,
                *slot,
                *lun,
                *size,
                start_sector,
                value,
            )
            .map_err(|e| EdlError::Session(format!("Patch failed: {e}")))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edl::test_support::*;

    #[test]
    fn protected_sector_overlap_is_checked_and_half_open() {
        assert!(ranges_overlap(10, 10, 15, 2).unwrap());
        assert!(ranges_overlap(10, 10, 0, 30).unwrap());
        assert!(!ranges_overlap(10, 10, 20, 5).unwrap());
        assert!(!ranges_overlap(10, 0, 5, 10).unwrap());
        assert!(ranges_overlap(u64::MAX, 1, 0, 1).is_err());
        assert!(ranges_overlap(0, 1, u64::MAX, 1).is_err());
    }

    #[test]
    fn unlabeled_erase_respects_keep_data_across_xmls() {
        let fw = crate::edl::test_support::TempFirmwareDir::new();
        fw.write("rawprogram0.xml", r#"<data><program label="userdata" physical_partition_number="0" start_sector="100" num_partition_sectors="20"/></data>"#);
        let ranges = collect_protected_ranges(&[fw.path().join("rawprogram0.xml")]).unwrap();
        let doc = ltbox_core::xml::parse(r#"<data><erase physical_partition_number="0" start_sector="90" num_partition_sectors="40"/><erase physical_partition_number="1" start_sector="90" num_partition_sectors="40"/><erase physical_partition_number="0" start_sector="NUM_DISK_SECTORS-1." num_partition_sectors="40"/></data>"#).unwrap();
        let nodes: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("erase"))
            .collect();
        assert_eq!(
            keep_data_erase_label(&nodes[0], false, &ranges).unwrap(),
            Some("userdata".into())
        );
        assert_eq!(
            keep_data_erase_label(&nodes[0], true, &ranges).unwrap(),
            None
        );
        assert_eq!(
            keep_data_erase_label(&nodes[1], false, &ranges).unwrap(),
            None
        );
        assert_eq!(
            keep_data_erase_label(&nodes[2], false, &ranges).unwrap(),
            None
        );
    }

    #[test]
    fn require_destructive_coords_demands_lun_and_start_sector() {
        // Both present (start_sector may be a formula string) → accepted.
        let ok = ltbox_core::xml::parse(
            r#"<data><program physical_partition_number="0" start_sector="NUM_DISK_SECTORS-33."/></data>"#,
        )
        .unwrap();
        assert!(require_destructive_coords(&first_node(&ok, "program"), "<program>").is_ok());

        // Missing start_sector → rejected (would default to sector 0 = GPT).
        let no_start =
            ltbox_core::xml::parse(r#"<data><program physical_partition_number="2"/></data>"#)
                .unwrap();
        assert!(
            require_destructive_coords(&first_node(&no_start, "program"), "<program>").is_err()
        );

        // Missing physical_partition_number → rejected (would default to LUN 0).
        let no_lun = ltbox_core::xml::parse(r#"<data><erase start_sector="34"/></data>"#).unwrap();
        assert!(require_destructive_coords(&first_node(&no_lun, "erase"), "<erase>").is_err());
    }

    #[test]
    fn program_plan_resolves_writes_placeholders_and_missing_images() {
        let fw = TempFirmwareDir::new();
        fw.write_bytes("boot.img", &[0u8; 4096]);
        let doc = ltbox_core::xml::parse(
            r#"<data>
                <program label="boot_a" filename="boot.img" num_partition_sectors="8"
                         physical_partition_number="4" start_sector="100" slot="1"
                         file_sector_offset="2"/>
                <program label="PrimaryGPT" filename="" num_partition_sectors="6"
                         physical_partition_number="0" start_sector="0"/>
                <program label="dtbo_a" filename="dtbo.img" num_partition_sectors="8"
                         physical_partition_number="4" start_sector="200"/>
            </data>"#,
        )
        .unwrap();
        let nodes: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("program"))
            .collect();

        assert_eq!(
            plan_program_node(&nodes[0], fw.path(), 512).unwrap(),
            ProgramNodePlan::Write(ProgramWrite {
                label: "boot_a".into(),
                image_path: fw.path().join("boot.img"),
                lun: 4,
                slot: 1,
                start_sector: "100".into(),
                num_sectors: 8,
                byte_offset: 1024,
            })
        );
        assert_eq!(
            plan_program_node(&nodes[1], fw.path(), 512).unwrap(),
            ProgramNodePlan::Skip
        );
        assert_eq!(
            plan_program_node(&nodes[2], fw.path(), 512).unwrap(),
            ProgramNodePlan::MissingImage {
                label: "dtbo_a".into(),
                image_path: fw.path().join("dtbo.img"),
            }
        );
    }

    #[test]
    fn program_plan_rejects_bad_geometry_before_any_transfer() {
        let fw = TempFirmwareDir::new();
        fw.write_bytes("boot.img", &[0u8; 1024]);
        for node_xml in [
            // Missing start_sector would steer the write at the primary GPT.
            r#"<program label="boot_a" filename="boot.img" num_partition_sectors="2"
                        physical_partition_number="4"/>"#,
            // Offset at or past the end of the image.
            r#"<program label="boot_a" filename="boot.img" num_partition_sectors="2"
                        physical_partition_number="4" start_sector="0"
                        file_sector_offset="2"/>"#,
            // Offset multiply overflows u64.
            r#"<program label="boot_a" filename="boot.img" num_partition_sectors="2"
                        physical_partition_number="4" start_sector="0"
                        file_sector_offset="18446744073709551615"/>"#,
        ] {
            let xml = format!("<data>{node_xml}</data>");
            let doc = ltbox_core::xml::parse(&xml).unwrap();
            assert!(
                plan_program_node(&first_node(&doc, "program"), fw.path(), 512).is_err(),
                "{node_xml}"
            );
        }
    }

    #[test]
    fn erase_plan_keeps_coordinates_and_flags_efisp() {
        let doc = ltbox_core::xml::parse(
            r#"<data>
                <erase label="efisp" num_partition_sectors="16"
                       physical_partition_number="4" start_sector="NUM_DISK_SECTORS-16."/>
                <erase num_partition_sectors="0" physical_partition_number="0" start_sector="0"/>
                <erase num_partition_sectors="8" start_sector="0"/>
            </data>"#,
        )
        .unwrap();
        let nodes: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("erase"))
            .collect();
        assert_eq!(
            plan_erase_node(&nodes[0]).unwrap(),
            Some(EraseNodePlan {
                lun: 4,
                start_sector: "NUM_DISK_SECTORS-16.".into(),
                num_sectors: 16,
                efisp: true,
            })
        );
        assert_eq!(plan_erase_node(&nodes[1]).unwrap(), None);
        assert!(plan_erase_node(&nodes[2]).is_err());
    }

    #[test]
    fn node_within_lun_accepts_a_write_that_fits() {
        assert!(ensure_node_within_lun("<program>", 0, "34", 100, 1024).is_ok());
        // Exactly filling the disk is legal.
        assert!(ensure_node_within_lun("<program>", 0, "0", 1024, 1024).is_ok());
    }

    #[test]
    fn node_within_lun_rejects_a_count_larger_than_the_disk() {
        let err = ensure_node_within_lun("<program>", 4, "0", 2048, 1024).unwrap_err();
        assert!(
            err.to_string().contains("LUN 4 holds only 1024"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn node_within_lun_rejects_a_write_running_past_the_end() {
        let err = ensure_node_within_lun("<program>", 0, "1000", 100, 1024).unwrap_err();
        assert!(
            err.to_string().contains("run past the end"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn node_within_lun_rejects_start_plus_count_overflow() {
        let err =
            ensure_node_within_lun("<program>", 0, &u64::MAX.to_string(), 8, u64::MAX).unwrap_err();
        assert!(
            err.to_string().contains("overflows u64"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn node_within_lun_still_bounds_the_count_for_a_device_side_expression() {
        // `NUM_DISK_SECTORS-33.` is resolved by the programmer, not here, so
        // only the sector count can be checked — but it still must be.
        assert!(ensure_node_within_lun("<erase>", 0, "NUM_DISK_SECTORS-33.", 33, 1024).is_ok());
        assert!(ensure_node_within_lun("<erase>", 0, "NUM_DISK_SECTORS-33.", 4096, 1024).is_err());
    }

    #[test]
    fn wipe_erase_plan_keeps_xml_order_and_log_geometry() {
        let rawprogram = TempXml::new(
            r#"
            <data>
              <program label="metadata" physical_partition_number="0" start_sector="8192" num_partition_sectors="2048" />
              <program label="super" physical_partition_number="0" start_sector="16384" num_partition_sectors="4096" />
              <program label="frp" physical_partition_number="1" start_sector="24576" num_partition_sectors="128" />
              <program label="userdata_a" physical_partition_number="2" start_sector="32768" num_partition_sectors="0" />
              <program label="userdata_b" physical_partition_number="3" start_sector="65536" num_partition_sectors="8192" />
            </data>
            "#,
        );

        let plan = EdlSession::collect_wipe_erase_plan(&[rawprogram.path()])
            .expect("collect wipe erase plan");

        assert_eq!(
            plan.iter()
                .map(|entry| entry.label.as_str())
                .collect::<Vec<_>>(),
            ["metadata", "userdata_b"]
        );
        assert!(
            !plan.iter().any(|entry| entry.label == "frp"),
            "frp must not be pre-erased"
        );
        // Render without mutating the process-global GUI translator.
        let template = "Erase {label}: LUN {lun}, sector {start}, {sectors} sectors";
        assert_eq!(
            plan[0].log_line_with_template(template),
            "[EDL] Erase metadata: LUN 0, sector 8192, 2048 sectors"
        );
        assert_eq!(
            plan[1].log_line_with_template(template),
            "[EDL] Erase userdata_b: LUN 3, sector 65536, 8192 sectors"
        );
    }

    #[test]
    fn wipe_erase_plan_rejects_missing_destructive_coords() {
        // Missing start_sector would otherwise default to LBA 0 (primary GPT).
        let missing_start = TempXml::new(
            r#"
            <data>
              <program label="metadata" physical_partition_number="0" num_partition_sectors="2048" />
            </data>
            "#,
        );
        let err = EdlSession::collect_wipe_erase_plan(&[missing_start.path()])
            .expect_err("missing start_sector must fail");
        assert!(
            err.to_string().contains("start_sector"),
            "unexpected error: {err}"
        );

        // Missing physical_partition_number would otherwise default to LUN 0.
        let missing_lun = TempXml::new(
            r#"
            <data>
              <program label="userdata" start_sector="24576" num_partition_sectors="128" />
            </data>
            "#,
        );
        let err = EdlSession::collect_wipe_erase_plan(&[missing_lun.path()])
            .expect_err("missing physical_partition_number must fail");
        assert!(
            err.to_string().contains("physical_partition_number"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rawprogram_super_image_preflight_rejects_missing_image() {
        let fw = TempFirmwareDir::new();
        fw.write(
            "rawprogram0.xml",
            r#"<data><program label="super" filename="images/SUPER_1.IMG" num_partition_sectors="1" /></data>"#,
        );

        let rawprogram = fw.path().join("rawprogram0.xml");
        let err = EdlSession::preflight_rawprogram_super_images(&[rawprogram])
            .expect_err("missing split-super image must fail preflight");

        assert!(matches!(err, EdlError::Session(_)));
        let message = err.to_string();
        assert!(
            message.contains("SUPER_1.IMG"),
            "unexpected error: {message}"
        );
        assert!(
            message.contains("rawprogram0.xml"),
            "unexpected error: {message}"
        );
    }

    #[test]
    fn rawprogram_super_image_preflight_allows_present_and_optional_missing_images() {
        let fw = TempFirmwareDir::new();
        let image_dir = fw.path().join("images");
        std::fs::create_dir_all(&image_dir).expect("create split-super image directory");
        std::fs::write(image_dir.join("SuPeR_2.ImG"), b"super").expect("write split-super image");
        fw.write(
            "rawprogram0.xml",
            r#"
            <data>
              <program label="super" filename="images/SuPeR_2.ImG" num_partition_sectors="1" />
              <program label="boot" filename="boot.img" num_partition_sectors="1" />
              <program label="super" filename="super.img" num_partition_sectors="1" />
              <program label="super" filename="super_ignored.img" num_partition_sectors="0" />
              <program label="placeholder" filename="" num_partition_sectors="1" />
            </data>
            "#,
        );

        let rawprogram = fw.path().join("rawprogram0.xml");
        EdlSession::preflight_rawprogram_super_images(&[rawprogram])
            .expect("present split-super and optional missing images should pass preflight");
    }

    #[test]
    fn pre_erase_plan_respects_wipe_and_erase_frp_combinations() {
        let rawprogram = TempXml::new(
            r#"
            <data>
              <program label="metadata" physical_partition_number="0" start_sector="8192" num_partition_sectors="2048" />
              <program label="frp" physical_partition_number="0" start_sector="24576" num_partition_sectors="128" />
              <program label="userdata" physical_partition_number="0" start_sector="65536" num_partition_sectors="8192" />
            </data>
            "#,
        );
        let labels = |wipe: bool, erase_frp: bool| -> Vec<String> {
            EdlSession::collect_pre_erase_plan(&[rawprogram.path()], wipe, erase_frp)
                .unwrap()
                .into_iter()
                .map(|entry| entry.label)
                .collect()
        };
        assert_eq!(labels(false, false), Vec::<String>::new());
        assert_eq!(labels(false, true), vec!["frp"]);
        assert_eq!(labels(true, false), vec!["metadata", "userdata"]);
        assert_eq!(labels(true, true), vec!["metadata", "frp", "userdata"]);
    }

    #[test]
    fn slot_b_remap_redirects_slot_a_skips_explicit_b_and_keeps_unslotted() {
        let fw = TempFirmwareDir::new();
        fw.write_bytes("boot.img", &[0u8; 4096]);
        fw.write_bytes("xbl.elf", &[0u8; 4096]);
        fw.write_bytes("super.img", &[0u8; 4096]);
        fw.write(
            "rawprogram4.xml",
            r#"<data>
                <program label="boot_a" filename="boot.img" physical_partition_number="4" start_sector="100" num_partition_sectors="8" />
                <program label="boot_b" filename="" physical_partition_number="4" start_sector="200" num_partition_sectors="8" />
                <program label="xbl_a" filename="xbl.elf" physical_partition_number="1" start_sector="34" num_partition_sectors="8" />
                <program label="xbl_b" filename="xbl.elf" physical_partition_number="2" start_sector="34" num_partition_sectors="8" />
                <program label="super" filename="super.img" physical_partition_number="0" start_sector="500" num_partition_sectors="8" />
            </data>"#,
        );
        let xml_path = fw.path().join("rawprogram4.xml");
        let xmls = std::slice::from_ref(&xml_path);
        let remap = SlotBRemap::from_xmls(xmls).unwrap();

        let boot_a = ProgramWrite {
            label: "boot_a".into(),
            image_path: fw.path().join("boot.img"),
            lun: 4,
            slot: 0,
            start_sector: "100".into(),
            num_sectors: 8,
            byte_offset: 0,
        };
        let remapped = remap
            .resolve_write(boot_a, FlashSlot::B, 4096)
            .unwrap()
            .unwrap();
        assert_eq!(remapped.label, "boot_b");
        assert_eq!(remapped.lun, 4);
        assert_eq!(remapped.start_sector, "200");

        let xbl_a = ProgramWrite {
            label: "xbl_a".into(),
            image_path: fw.path().join("xbl.elf"),
            lun: 1,
            slot: 0,
            start_sector: "34".into(),
            num_sectors: 8,
            byte_offset: 0,
        };
        let xbl_resolved = remap.resolve_write(xbl_a, FlashSlot::B, 4096).unwrap();
        assert!(xbl_resolved.is_none());

        let super_write = ProgramWrite {
            label: "super".into(),
            image_path: fw.path().join("super.img"),
            lun: 0,
            slot: 0,
            start_sector: "500".into(),
            num_sectors: 8,
            byte_offset: 0,
        };
        let kept = remap
            .resolve_write(super_write, FlashSlot::B, 4096)
            .unwrap()
            .unwrap();
        assert_eq!(kept.label, "super");
        assert_eq!(kept.lun, 0);
        assert_eq!(kept.start_sector, "500");
    }
}
