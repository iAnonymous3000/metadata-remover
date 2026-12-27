use crate::{MetadataEntry, MetadataInfo};
use std::collections::BTreeSet;
use std::ops::Range;

// Main pages, reduced-resolution images and metadata IFDs share one budget.
// Keep the previous aggregate entry ceiling (64 * 2048) even for long scans.
const MAX_IFDS: usize = 1024;
const MAX_IFD_ENTRIES: usize = 2048;
const MAX_TOTAL_ENTRIES: usize = 131_072;
const MAX_BLOCKS: usize = 262_144;
const MAX_DISPLAY_ENTRIES: usize = 4096;

#[derive(Clone, Copy)]
struct Endian {
    big: bool,
}

struct IfdEntry {
    tag: u16,
    format: u16,
    count: u32,
    offset: usize,
    value_range: Range<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Image,
    Metadata,
}

struct Directory {
    kind: Kind,
    offset: usize,
    entries: Vec<IfdEntry>,
    next: usize,
}

impl Directory {
    fn range(&self) -> Range<usize> {
        // parse_ifd has already checked the complete table and next pointer.
        self.offset..self.offset + 6 + 12 * self.entries.len()
    }
}

struct Layout {
    endian: Endian,
    directories: Vec<Directory>,
}

// Directory links and pixel data are offsets in the original file. Check the
// entire layout before changing any bytes, including in embedded TIFFs.
fn layout(data: &[u8]) -> Result<Layout, String> {
    let endian = endian(data)?;
    if read_u16(data, 2, endian)? != 42 {
        return Err("Not a classic TIFF file".into());
    }
    let first = read_u32(data, 4, endian)? as usize;
    if first == 0 {
        return Err("TIFF is missing its first image directory".into());
    }
    let mut directories = Vec::new();
    let mut pending = vec![(first, Kind::Image)];
    let mut seen = BTreeSet::from([first]);
    let mut remaining = MAX_TOTAL_ENTRIES;
    while let Some((offset, kind)) = pending.pop() {
        let (entries, next) = parse_ifd(data, offset, endian)?;
        remaining = remaining
            .checked_sub(entries.len())
            .ok_or("Too many TIFF fields")?;
        let mut follow = |child: usize, child_kind| -> Result<(), String> {
            if child < 8 || !seen.insert(child) {
                return Err("TIFF has a missing, repeated or cyclic directory link".into());
            }
            if seen.len() > MAX_IFDS {
                return Err(format!("TIFF exceeds the limit of {MAX_IFDS} directories including subimages and metadata"));
            }
            pending.push((child, child_kind));
            Ok(())
        };
        for entry in &entries {
            let target = match entry.tag {
                // SubIFDs use LONG or IFD offsets, singly or as an array.
                330 if kind == Kind::Image && entry.count > 0 => Kind::Image,
                0x8769 | 0x8825 | 0xA005 if entry.count == 1 => Kind::Metadata,
                330 | 0x8769 | 0x8825 | 0xA005 => {
                    return Err("Unsupported TIFF directory link".into())
                }
                _ if entry.format == 13 => return Err("Unrecognized TIFF directory link".into()),
                _ => continue,
            };
            if !matches!(entry.format, 4 | 13) {
                return Err("Unsupported TIFF directory offset type".into());
            }
            for start in entry.value_range.clone().step_by(4) {
                follow(read_u32(data, start, endian)? as usize, target)?;
            }
        }
        if next != 0 {
            follow(next, kind)?;
        }
        directories.push(Directory {
            kind,
            offset,
            entries,
            next,
        });
    }
    let layout = Layout {
        endian,
        directories,
    };
    check_storage(data, &layout)?;
    Ok(layout)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Storage {
    Table,
    Keep,
    Erase,
    Profile(usize, usize),
}

fn block_field(entries: &[IfdEntry], tag: u16) -> Result<Option<&IfdEntry>, String> {
    let mut fields = entries.iter().filter(|e| e.tag == tag);
    let field = fields.next();
    if fields.next().is_some() || field.is_some_and(|f| !matches!(f.format, 3 | 4)) {
        return Err("Ambiguous TIFF image data layout".into());
    }
    Ok(field)
}

fn block_value(data: &[u8], entry: &IfdEntry, i: usize, endian: Endian) -> Result<usize, String> {
    let start = entry.value_range.start;
    if entry.format == 3 {
        Ok(read_u16(data, start + i * 2, endian)? as usize)
    } else {
        Ok(read_u32(data, start + i * 4, endian)? as usize)
    }
}

fn check_storage(data: &[u8], layout: &Layout) -> Result<(), String> {
    let mut spans = vec![(0..8, Storage::Table)];
    let mut blocks = MAX_BLOCKS;
    for dir in &layout.directories {
        spans.push((dir.range(), Storage::Table));
        for field in &dir.entries {
            if field.value_range.len() > 4 {
                let storage = if should_remove(data, dir.kind, field) {
                    Storage::Erase
                } else if field.tag == 34675 && field.format == 7 {
                    Storage::Profile(field.value_range.start, field.value_range.end)
                } else {
                    Storage::Keep
                };
                spans.push((field.value_range.clone(), storage));
            }
        }
        // Strips, tiles and JPEG interchange streams can be anywhere in the file.
        for (offset_tag, count_tag) in [(273, 279), (324, 325), (513, 514)] {
            let offsets = block_field(&dir.entries, offset_tag)?;
            let counts = block_field(&dir.entries, count_tag)?;
            let (offsets, counts) = match (offsets, counts) {
                (None, None) => continue,
                (Some(o), Some(c)) if dir.kind == Kind::Image && o.count == c.count => (o, c),
                _ => return Err("Cannot establish TIFF image data boundaries".into()),
            };
            let count = offsets.count as usize;
            blocks = blocks
                .checked_sub(count)
                .ok_or("Too many TIFF image blocks")?;
            for i in 0..count {
                let start = block_value(data, offsets, i, layout.endian)?;
                let size = block_value(data, counts, i, layout.endian)?;
                if size == 0 && start == 0 {
                    continue; // sparse tile
                }
                let end = start
                    .checked_add(size)
                    .filter(|&v| v <= data.len() && v > start)
                    .ok_or("Invalid TIFF image data range")?;
                spans.push((start..end, Storage::Keep));
            }
        }
    }
    // Shared retained data and shared discarded data are fine. Aliasing
    // across these sets, or into any directory, makes in-place edits unsafe.
    spans.sort_unstable_by_key(|(range, _)| range.start);
    let mut end = 0;
    let mut previous = Storage::Table;
    for (range, role) in spans {
        if range.start < end && (role != previous || role == Storage::Table) {
            return Err("TIFF metadata overlaps a directory or retained image data".into());
        }
        end = end.max(range.end);
        previous = role;
    }
    Ok(())
}

// Some scientific readers depend on structured ImageDescription data to
// interpret the frame axes and dimensions. Do not drop it like a camera label.
fn structured_description(data: &[u8], field: &IfdEntry) -> bool {
    if field.tag != 270 {
        return false;
    }
    let bytes = &data[field.value_range.clone()];
    let start = bytes[..bytes.len().min(256)].trim_ascii_start();
    matches!(start.first(), Some(b'<' | b'{' | b'['))
        || start.starts_with(b"ImageJ=")
        || start.starts_with(b"Aperio ")
}

fn should_remove(data: &[u8], kind: Kind, entry: &IfdEntry) -> bool {
    kind == Kind::Metadata || (is_metadata_tag(entry.tag) && !structured_description(data, entry))
}

pub fn validate(data: &[u8]) -> Result<(), String> {
    layout(data).map(|_| ())
}

pub fn extract_metadata(data: &[u8]) -> MetadataInfo {
    let mut info = MetadataInfo {
        file_type: "tiff".into(),
        metadata_found: Vec::new(),
        total_metadata_bytes: 0,
    };
    let parsed = match layout(data) {
        Ok(parsed) => parsed,
        Err(message) => {
            info.metadata_found
                .push(MetadataEntry::limited("TIFF directories", message));
            return info;
        }
    };
    let mut spatial = false;
    let mut profile = false;
    let mut structured = false;
    let mut omitted = 0;
    for dir in &parsed.directories {
        for entry in &dir.entries {
            if dir.kind == Kind::Image {
                spatial |= matches!(entry.tag, 33550 | 33922 | 34264 | 34735..=34737);
                profile |= entry.tag == 34675;
                if structured_description(data, entry) {
                    structured = true;
                    continue;
                }
            }
            if let Some(label) = metadata_tag_label(entry.tag) {
                info.total_metadata_bytes = info
                    .total_metadata_bytes
                    .saturating_add(entry.value_range.len());
                if info.metadata_found.len() == MAX_DISPLAY_ENTRIES {
                    omitted += 1;
                    continue;
                }
                info.metadata_found.push(MetadataEntry {
                    category: metadata_category(entry.tag).into(),
                    name: label.into(),
                    value: display_value(data, entry, parsed.endian)
                        .unwrap_or_else(|| format!("{} bytes", entry.value_range.len())),
                });
            }
        }
    }
    if omitted > 0 {
        info.metadata_found.push(MetadataEntry {
            category: "TIFF metadata".into(),
            name: "Additional fields".into(),
            value: format!("{omitted} more fields found"),
        });
    }
    if spatial {
        info.metadata_found.push(MetadataEntry::limited(
            "GeoTIFF location",
            "Map coordinates or spatial reference data may remain. Removing them could invalidate the map.",
        ));
    }
    if profile {
        info.metadata_found.push(MetadataEntry::preserved_profile());
    }
    if structured {
        info.metadata_found.push(MetadataEntry::limited(
            "Structured image description",
            "Kept to preserve image dimensions and frame information. Review this description for identifying details.",
        ));
    }
    info
}

pub fn remove_metadata(data: &[u8]) -> Result<Vec<u8>, String> {
    let parsed = layout(data)?;
    let mut out = data.to_vec();
    for dir in &parsed.directories {
        let mut dest = dir.offset + 2;
        for entry in &dir.entries {
            if should_remove(data, dir.kind, entry) {
                if entry.value_range.len() > 4 {
                    out[entry.value_range.clone()].fill(0);
                }
                continue;
            }
            if entry.tag == 34675 && entry.format == 7 && entry.value_range.len() > 4 {
                crate::icc::rename(&mut out[entry.value_range.clone()]);
            }
            if dest != entry.offset {
                out[dest..dest + 12].copy_from_slice(&data[entry.offset..entry.offset + 12]);
            }
            dest += 12;
        }
        if dir.kind == Kind::Metadata {
            out[dir.range()].fill(0);
        } else if dest + 4 < dir.range().end {
            let count = (dest - dir.offset - 2) / 12;
            write_u16(&mut out, dir.offset, count as u16, parsed.endian)?;
            write_u32(&mut out, dest, dir.next as u32, parsed.endian)?;
            out[dest + 4..dir.range().end].fill(0);
        }
    }
    Ok(out)
}

fn parse_ifd(
    data: &[u8],
    ifd_offset: usize,
    endian: Endian,
) -> Result<(Vec<IfdEntry>, usize), String> {
    let entry_count = read_u16(data, ifd_offset, endian)? as usize;
    if entry_count > MAX_IFD_ENTRIES {
        return Err("TIFF IFD contains too many entries".to_string());
    }
    let entries_start = ifd_offset
        .checked_add(2)
        .ok_or_else(|| "Invalid TIFF IFD".to_string())?;
    let next_ifd_offset = entries_start
        .checked_add(
            entry_count
                .checked_mul(12)
                .ok_or_else(|| "Invalid TIFF IFD".to_string())?,
        )
        .ok_or_else(|| "Invalid TIFF IFD".to_string())?;
    if next_ifd_offset.saturating_add(4) > data.len() {
        return Err("Invalid TIFF IFD".to_string());
    }

    let mut entries = Vec::with_capacity(entry_count);
    for index in 0..entry_count {
        let offset = entries_start + index * 12;
        let tag = read_u16(data, offset, endian)?;
        let format = read_u16(data, offset + 2, endian)?;
        let count = read_u32(data, offset + 4, endian)?;
        let value_range = value_range(data, offset, format, count, endian)?;
        entries.push(IfdEntry {
            tag,
            format,
            count,
            offset,
            value_range,
        });
    }

    let next_ifd = read_u32(data, next_ifd_offset, endian)? as usize;
    Ok((entries, next_ifd))
}

fn value_range(
    data: &[u8],
    entry_offset: usize,
    format: u16,
    count: u32,
    endian: Endian,
) -> Result<std::ops::Range<usize>, String> {
    let type_size =
        tiff_type_size(format).ok_or_else(|| "Unsupported TIFF field type".to_string())?;
    let data_size = (count as usize)
        .checked_mul(type_size)
        .ok_or_else(|| "Invalid TIFF field size".to_string())?;
    if data_size <= 4 {
        let start = entry_offset + 8;
        return Ok(start..start + data_size);
    }

    let start = read_u32(data, entry_offset + 8, endian)? as usize;
    let end = start
        .checked_add(data_size)
        .ok_or_else(|| "Invalid TIFF field offset".to_string())?;
    if end > data.len() {
        return Err("Invalid TIFF field offset".to_string());
    }
    Ok(start..end)
}

fn display_value(data: &[u8], entry: &IfdEntry, endian: Endian) -> Option<String> {
    let value = data.get(entry.value_range.clone())?;
    match entry.format {
        2 if value.len() > 512 => Some(format!("{} bytes of text", value.len())),
        2 => Some(
            String::from_utf8_lossy(value)
                .trim_end_matches('\0')
                .trim()
                .to_string(),
        ),
        3 if entry.count == 1 => read_u16(value, 0, endian)
            .ok()
            .map(|value| value.to_string()),
        4 if entry.count == 1 => read_u32(value, 0, endian)
            .ok()
            .map(|value| value.to_string()),
        _ => Some(format!("{} bytes", value.len())),
    }
}

fn metadata_tag_label(tag: u16) -> Option<&'static str> {
    match tag {
        0x010D => Some("Document name"),
        0x010E => Some("Image description"),
        0x010F => Some("Camera make"),
        0x0110 => Some("Camera model"),
        0x011D => Some("Page name"),
        0x0131 => Some("Software"),
        0x0132 => Some("DateTime"),
        0x013B => Some("Artist"),
        0x013C => Some("Host computer"),
        0x02BC => Some("XMP data"),
        0x8298 => Some("Copyright"),
        0x83BB => Some("IPTC data"),
        0x8649 => Some("Photoshop data"),
        0x8769 => Some("EXIF IFD"),
        0x8825 => Some("GPS IFD"),
        0xA005 => Some("Interoperability IFD"),
        0x9003 => Some("DateTimeOriginal"),
        0x9004 => Some("DateTimeDigitized"),
        0x9286 => Some("User comment"),
        0x9C9B..=0x9C9F => Some("Windows descriptive field"),
        0xA420 => Some("Image unique ID"),
        0xA430 => Some("Camera owner"),
        0xA431 => Some("Camera serial number"),
        0xA433 => Some("Lens make"),
        0xA434 => Some("Lens model"),
        0xA435 => Some("Lens serial number"),
        _ => None,
    }
}

fn metadata_category(tag: u16) -> &'static str {
    match tag {
        0x8825 => "Location",
        0x02BC => "XMP",
        0x83BB | 0x8649 => "IPTC",
        _ => "TIFF metadata",
    }
}

fn is_metadata_tag(tag: u16) -> bool {
    metadata_tag_label(tag).is_some()
}

fn tiff_type_size(format: u16) -> Option<usize> {
    match format {
        1 | 2 | 6 | 7 => Some(1),
        3 | 8 => Some(2),
        4 | 9 | 11 | 13 => Some(4),
        5 | 10 | 12 => Some(8),
        _ => None,
    }
}

fn endian(data: &[u8]) -> Result<Endian, String> {
    if data.len() < 8 {
        return Err("File too small".to_string());
    }
    match data.get(0..2) {
        Some(b"MM") => Ok(Endian { big: true }),
        Some(b"II") => Ok(Endian { big: false }),
        _ => Err("Not a valid TIFF file".to_string()),
    }
}

fn read_u16(data: &[u8], offset: usize, endian: Endian) -> Result<u16, String> {
    let bytes = data
        .get(offset..offset.saturating_add(2))
        .ok_or_else(|| "Unexpected end of TIFF file".to_string())?;
    Ok(if endian.big {
        u16::from_be_bytes([bytes[0], bytes[1]])
    } else {
        u16::from_le_bytes([bytes[0], bytes[1]])
    })
}

fn read_u32(data: &[u8], offset: usize, endian: Endian) -> Result<u32, String> {
    let bytes = data
        .get(offset..offset.saturating_add(4))
        .ok_or_else(|| "Unexpected end of TIFF file".to_string())?;
    Ok(if endian.big {
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    } else {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    })
}

fn write_u16(data: &mut [u8], offset: usize, value: u16, endian: Endian) -> Result<(), String> {
    let bytes = if endian.big {
        value.to_be_bytes()
    } else {
        value.to_le_bytes()
    };
    let target = data
        .get_mut(offset..offset + 2)
        .ok_or_else(|| "Unexpected end of TIFF file".to_string())?;
    target.copy_from_slice(&bytes);
    Ok(())
}

fn write_u32(data: &mut [u8], offset: usize, value: u32, endian: Endian) -> Result<(), String> {
    let bytes = if endian.big {
        value.to_be_bytes()
    } else {
        value.to_le_bytes()
    };
    let target = data
        .get_mut(offset..offset + 4)
        .ok_or_else(|| "Unexpected end of TIFF file".to_string())?;
    target.copy_from_slice(&bytes);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn entry(tag: u16, format: u16, count: u32, value: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&format.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out
    }

    fn sample_tiff() -> Vec<u8> {
        let secret = b"SecretCam\0";
        let pixels = [0xAA, 0xBB, 0xCC, 0xDD];
        let secret_offset = 8 + 2 + 5 * 12 + 4;
        let pixel_offset = secret_offset + secret.len();

        let mut data = Vec::new();
        data.extend_from_slice(b"II");
        data.extend_from_slice(&42u16.to_le_bytes());
        data.extend_from_slice(&8u32.to_le_bytes());
        data.extend_from_slice(&5u16.to_le_bytes());
        data.extend_from_slice(&entry(0x0100, 4, 1, 1));
        data.extend_from_slice(&entry(0x0101, 4, 1, 1));
        data.extend_from_slice(&entry(0x0131, 2, secret.len() as u32, secret_offset as u32));
        data.extend_from_slice(&entry(0x0111, 4, 1, pixel_offset as u32));
        data.extend_from_slice(&entry(0x0117, 4, 1, pixels.len() as u32));
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(secret);
        data.extend_from_slice(&pixels);
        data
    }

    fn clean_tiff() -> Vec<u8> {
        let pixels = [0xAA, 0xBB, 0xCC, 0xDD];
        let pixel_offset = 8 + 2 + 4 * 12 + 4;

        let mut data = Vec::new();
        data.extend_from_slice(b"II");
        data.extend_from_slice(&42u16.to_le_bytes());
        data.extend_from_slice(&8u32.to_le_bytes());
        data.extend_from_slice(&4u16.to_le_bytes());
        data.extend_from_slice(&entry(0x0100, 4, 1, 1));
        data.extend_from_slice(&entry(0x0101, 4, 1, 1));
        data.extend_from_slice(&entry(0x0111, 4, 1, pixel_offset as u32));
        data.extend_from_slice(&entry(0x0117, 4, 1, pixels.len() as u32));
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&pixels);
        data
    }

    #[test]
    fn leaves_clean_tiff_without_metadata_unchanged() {
        let data = clean_tiff();

        validate(&data).unwrap();
        assert!(extract_metadata(&data).metadata_found.is_empty());
        assert_eq!(remove_metadata(&data).unwrap(), data);
    }

    #[test]
    fn removes_tiff_ifd_metadata_without_touching_image_data() {
        let data = sample_tiff();

        let info = extract_metadata(&data);
        assert!(info
            .metadata_found
            .iter()
            .any(|entry| entry.name == "Software" && entry.value == "SecretCam"));

        let cleaned = remove_metadata(&data).unwrap();
        assert!(!cleaned
            .windows(b"SecretCam".len())
            .any(|w| w == b"SecretCam"));
        assert!(cleaned.windows(4).any(|w| w == [0xAA, 0xBB, 0xCC, 0xDD]));
        assert!(extract_metadata(&cleaned).metadata_found.is_empty());
    }

    #[test]
    fn rejects_tiff_with_invalid_value_offset() {
        let mut data = Vec::new();
        data.extend_from_slice(b"II");
        data.extend_from_slice(&42u16.to_le_bytes());
        data.extend_from_slice(&8u32.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&entry(0x0131, 2, 16, 4096));
        data.extend_from_slice(&0u32.to_le_bytes());

        assert_eq!(
            validate(&data),
            Err("Invalid TIFF field offset".to_string())
        );
        assert!(remove_metadata(&data).is_err());
    }

    #[test]
    fn refuses_to_erase_an_image_aliased_as_an_exif_directory() {
        let mut data = Vec::new();
        data.extend_from_slice(b"II");
        data.extend_from_slice(&42u16.to_le_bytes());
        data.extend_from_slice(&8u32.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&entry(0x8769, 4, 1, 8));
        data.extend_from_slice(&0u32.to_le_bytes());

        assert!(validate(&data).is_err());
        assert!(remove_metadata(&data).is_err());
        assert_eq!(
            extract_metadata(&data).metadata_found[0].category,
            "Limited verification"
        );
    }

    pub(crate) fn labeled_pages(pages: u32) -> Vec<u8> {
        let mut data = b"II*\0\x08\0\0\0".to_vec();
        for i in 1..=pages {
            data.extend_from_slice(&1u16.to_le_bytes());
            data.extend(entry(270, 2, 4, u32::from_le_bytes(*b"ABC\0")));
            let next = if i < pages { 8 + 18 * i } else { 0 };
            data.extend(next.to_le_bytes());
        }
        data
    }

    #[test]
    fn main_directory_limit_rejects_partial_results() {
        for pages in [64u32, 65, 1024] {
            let data = labeled_pages(pages);
            assert_eq!(extract_metadata(&data).metadata_found.len(), pages as usize);
            let copy = remove_metadata(&data).unwrap();
            assert!(!copy.windows(3).any(|s| s == b"ABC"));
            assert_eq!(remove_metadata(&copy).unwrap(), copy);
        }
        let too_many = labeled_pages(1025);
        assert!(validate(&too_many).unwrap_err().contains("1024"));
        assert!(remove_metadata(&too_many).is_err());
    }

    #[test]
    fn visits_subifd_arrays_children_and_siblings_but_keeps_spatial_data() {
        for format in [4, 13] {
            let mut data = b"II*\0\x08\0\0\0\x01\0".to_vec();
            data.extend(entry(330, format, 2, 26));
            data.extend(0u32.to_le_bytes());
            data.extend(34u32.to_le_bytes());
            data.extend(64u32.to_le_bytes());
            // One child has a subimage. The other is the head of a chain.
            for extra in [entry(330, format, 1, 94), entry(34737, 2, 4, 0)] {
                data.extend(2u16.to_le_bytes());
                data.extend(entry(270, 2, 4, u32::from_le_bytes(*b"ONE\0")));
                data.extend(extra);
                data.extend(if data.len() == 90 { 112u32 } else { 0 }.to_le_bytes());
            }
            for value in [*b"TWO\0", *b"END\0"] {
                data.extend(1u16.to_le_bytes());
                data.extend(entry(315, 2, 4, u32::from_le_bytes(value)));
                data.extend(0u32.to_le_bytes());
            }
            assert_eq!(extract_metadata(&data).metadata_found.len(), 5);
            let clean = remove_metadata(&data).unwrap();
            assert_eq!(&clean[..34], &data[..34]);
            for text in [b"ONE", b"TWO", b"END"] {
                assert!(!clean.windows(3).any(|b| b == text));
            }
            let remain = extract_metadata(&clean).metadata_found;
            assert_eq!(remain.len(), 1);
            assert_eq!(remain[0].name, "GeoTIFF location");
            assert_eq!(remove_metadata(&clean).unwrap(), clean);
        }
    }

    #[test]
    fn rejects_dangling_ambiguous_or_unbounded_subimages() {
        for (tag, kind, count, offset) in [
            (330, 13, 1, 0),
            (330, 4, 1, 8),
            (330, 13, 1, 4096),
            (330, 3, 1, 26),
            (330, 13, 0, 0),
            (1234, 13, 1, 26),
            (330, 13, 1, u32::MAX),
        ] {
            let mut data = b"II*\0\x08\0\0\0\x01\0".to_vec();
            data.extend(entry(tag, kind, count, offset));
            data.extend([0; 10]);
            assert!(validate(&data).is_err(), "{tag} {kind} {count} {offset}");
            assert!(remove_metadata(&data).is_err());
        }
        let mut chain = labeled_pages(1025);
        for i in 0..1024 {
            let offset = 10 + 18 * i;
            chain[offset..offset + 12].copy_from_slice(&entry(330, 13, 1, (offset + 16) as u32));
            chain[offset + 12..offset + 16].fill(0);
        }
        assert!(validate(&chain).unwrap_err().contains("1024"));
    }

    #[test]
    fn refuses_overlaps_between_erasures_and_image_data() {
        for offset in [0, 10, 78] {
            let mut data = sample_tiff();
            // The description occupies [74..84), pixels [84..88).
            data[54..58].copy_from_slice(&u32::to_le_bytes(offset));
            assert!(remove_metadata(&data).is_err());
        }
        let mut data = sample_tiff();
        // A kept tag still refers to the same value as the software label.
        data[10..22].copy_from_slice(&entry(34737, 2, 10, 74));
        assert!(remove_metadata(&data).is_err());
    }

    #[test]
    fn removes_document_names_but_keeps_spatial_fields_in_review() {
        let mut data = b"II*\0\x08\0\0\0\x04\0".to_vec();
        for tag in [269, 285, 316] {
            data.extend(entry(tag, 2, 4, u32::from_le_bytes(*b"XYZ\0")));
        }
        data.extend(entry(33922, 12, 6, 62));
        data.extend(0u32.to_le_bytes());
        let coords: Vec<u8> = [0., 0., 0., 22.25, 48.5, 0.]
            .into_iter()
            .flat_map(f64::to_le_bytes)
            .collect();
        data.extend(&coords);
        let copy = remove_metadata(&data).unwrap();
        assert!(!copy.windows(3).any(|s| s == b"XYZ"));
        assert_eq!(&copy[62..], coords);
        let info = extract_metadata(&copy);
        assert_eq!(info.metadata_found.len(), 1);
        assert_eq!(info.metadata_found[0].name, "GeoTIFF location");
    }

    #[test]
    fn preserves_structured_scientific_descriptions() {
        for s in [
            b"{\"shape\":[4,3,2]}".as_slice(),
            b"<?xml version=\"1.0\"?><OME/>",
            b"ImageJ=1.54\nimages=2",
        ] {
            let mut data = b"II*\0\x08\0\0\0\x01\0".to_vec();
            data.extend(entry(270, 2, s.len() as u32, 26));
            data.extend([0; 4]);
            data.extend(s);
            assert_eq!(remove_metadata(&data).unwrap(), data);
            assert_eq!(
                extract_metadata(&data).metadata_found[0].name,
                "Structured image description"
            );
        }
    }

    #[test]
    fn a_subimage_profile_is_renamed_and_flagged_without_moving_it() {
        use crate::icc::tests::{expected, SAMPLE};
        let mut data = b"II*\0\x08\0\0\0\x01\0".to_vec();
        data.extend(entry(330, 13, 1, 26));
        data.extend([0; 4]);
        data.extend(1u16.to_le_bytes());
        data.extend(entry(34675, 7, SAMPLE.len() as u32, 44));
        data.extend([0; 4]);
        data.extend(SAMPLE);
        let clean = remove_metadata(&data).unwrap();
        assert_eq!(&clean[..44], &data[..44]);
        assert_eq!(clean[44..], expected());
        assert_eq!(
            extract_metadata(&clean).metadata_found[0].name,
            "ICC color profile"
        );
    }
}
