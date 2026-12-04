//! Rewrites a TrueType font's character map and names, leaving its glyphs,
//! colour layers and substitutions as they are.

/// `font` with `m` mapped to the space's glyph, its family and full name
/// set to `family` and its PostScript name to `postscript`. `None` if it
/// isn't a TrueType font with a format 12 character map.
pub fn adapt(font: &[u8], family: &str, postscript: &str) -> Option<Vec<u8>> {
    let mut tables = tables(font)?;
    let cmap = tables.iter_mut().find(|(tag, _)| tag == b"cmap")?;
    cmap.1 = with_m(&cmap.1)?;
    let names = name_table(&[(1, family), (2, "Regular"), (4, family), (6, postscript)]);
    match tables.iter_mut().find(|(tag, _)| tag == b"name") {
        Some(name) => name.1 = names,
        None => tables.push((*b"name", names)),
    }
    tables.sort_by_key(|(tag, _)| *tag);
    Some(write(font.get(0..4)?, &mut tables))
}

type Table = ([u8; 4], Vec<u8>);

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn tables(font: &[u8]) -> Option<Vec<Table>> {
    let count = u16_at(font, 4)?;
    (0..usize::from(count))
        .map(|index| {
            let record = 12 + 16 * index;
            let tag = font.get(record..record + 4)?.try_into().ok()?;
            let offset = u32_at(font, record + 8)? as usize;
            let length = u32_at(font, record + 12)? as usize;
            Some((tag, font.get(offset..offset.checked_add(length)?)?.to_vec()))
        })
        .collect()
}

/// A character map of the font's format 12 subtable, plus `m`, offered for
/// both Unicode platforms.
fn with_m(cmap: &[u8]) -> Option<Vec<u8>> {
    let subtables = u16_at(cmap, 2)?;
    let subtable = (0..usize::from(subtables))
        .filter_map(|index| u32_at(cmap, 4 + 8 * index + 4))
        .map(|offset| offset as usize)
        .find(|&offset| u16_at(cmap, offset) == Some(12))?;
    let count = u32_at(cmap, subtable + 12)? as usize;
    let mut groups: Vec<[u32; 3]> = (0..count)
        .map(|index| {
            let at = subtable + 16 + 12 * index;
            Some([
                u32_at(cmap, at)?,
                u32_at(cmap, at + 4)?,
                u32_at(cmap, at + 8)?,
            ])
        })
        .collect::<Option<_>>()?;
    let m = u32::from('m');
    if !groups
        .iter()
        .any(|[start, end, _]| (*start..=*end).contains(&m))
    {
        let space = groups
            .iter()
            .find(|[start, end, _]| (*start..=*end).contains(&0x20))
            .map_or(0, |[start, _, glyph]| glyph + (0x20 - start));
        groups.push([m, m, space]);
        groups.sort_unstable();
    }

    let mut out = Vec::new();
    out.extend(0u16.to_be_bytes());
    out.extend(2u16.to_be_bytes());
    for (platform, encoding) in [(0u16, 4u16), (3, 10)] {
        out.extend(platform.to_be_bytes());
        out.extend(encoding.to_be_bytes());
        out.extend(20u32.to_be_bytes());
    }
    out.extend(12u16.to_be_bytes());
    out.extend(0u16.to_be_bytes());
    out.extend(u32::try_from(16 + 12 * groups.len()).ok()?.to_be_bytes());
    out.extend(0u32.to_be_bytes());
    out.extend(u32::try_from(groups.len()).ok()?.to_be_bytes());
    for group in groups {
        for field in group {
            out.extend(field.to_be_bytes());
        }
    }
    Some(out)
}

/// A format 0 naming table with Windows English records.
fn name_table(records: &[(u16, &str)]) -> Vec<u8> {
    let strings: Vec<Vec<u8>> = records
        .iter()
        .map(|(_, text)| text.encode_utf16().flat_map(u16::to_be_bytes).collect())
        .collect();
    let count = records.len() as u16;
    let mut out = Vec::new();
    out.extend(0u16.to_be_bytes());
    out.extend(count.to_be_bytes());
    out.extend((6 + 12 * count).to_be_bytes());
    let mut offset = 0u16;
    for ((id, _), string) in records.iter().zip(&strings) {
        let length = string.len() as u16;
        for field in [3, 1, 0x409, *id, length, offset] {
            out.extend(field.to_be_bytes());
        }
        offset += length;
    }
    out.extend(strings.concat());
    out
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

fn write(version: &[u8], tables: &mut [Table]) -> Vec<u8> {
    // The whole-font checksum is recomputed below, over a zeroed field.
    if let Some((_, head)) = tables.iter_mut().find(|(tag, _)| tag == b"head")
        && let Some(adjustment) = head.get_mut(8..12)
    {
        adjustment.fill(0);
    }
    let count = tables.len() as u16;
    let power = 1u16 << (15 - count.leading_zeros());
    let mut out = Vec::new();
    out.extend(version);
    out.extend(count.to_be_bytes());
    out.extend((power * 16).to_be_bytes());
    out.extend((power.trailing_zeros() as u16).to_be_bytes());
    out.extend((count * 16 - power * 16).to_be_bytes());
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in tables.iter() {
        out.extend(tag);
        out.extend(checksum(data).to_be_bytes());
        out.extend((offset as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        offset += data.len().next_multiple_of(4);
    }
    let mut head_at = None;
    for (tag, data) in tables.iter() {
        if tag == b"head" {
            head_at = Some(out.len());
        }
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    if let Some(at) = head_at {
        let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(checksum(&out));
        out[at + 8..at + 12].copy_from_slice(&adjustment.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font(tables: &[Table]) -> Vec<u8> {
        write(&[0, 1, 0, 0], &mut tables.to_vec())
    }

    fn format_12(groups: &[[u32; 3]]) -> Vec<u8> {
        let mut cmap = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12];
        cmap.extend(12u16.to_be_bytes());
        cmap.extend(0u16.to_be_bytes());
        cmap.extend((16 + 12 * groups.len() as u32).to_be_bytes());
        cmap.extend(0u32.to_be_bytes());
        cmap.extend((groups.len() as u32).to_be_bytes());
        for group in groups {
            for field in group {
                cmap.extend(field.to_be_bytes());
            }
        }
        cmap
    }

    fn groups(cmap: &[u8]) -> Vec<[u32; 3]> {
        let count = u32_at(cmap, 20 + 12).unwrap() as usize;
        (0..count)
            .map(|i| {
                let at = 20 + 16 + 12 * i;
                [
                    u32_at(cmap, at).unwrap(),
                    u32_at(cmap, at + 4).unwrap(),
                    u32_at(cmap, at + 8).unwrap(),
                ]
            })
            .collect()
    }

    #[test]
    fn maps_m_to_the_space_and_renames() {
        let head = vec![7; 54];
        let glyphs = vec![1, 2, 3];
        let original = font(&[
            (
                *b"cmap",
                format_12(&[[0x20, 0x20, 1], [0x1F600, 0x1F601, 5]]),
            ),
            (*b"glyf", glyphs.clone()),
            (*b"head", head),
        ]);
        let adapted = adapt(&original, "Family", "PostScript").unwrap();
        let tables = tables(&adapted).unwrap();
        let tags: Vec<_> = tables.iter().map(|(tag, _)| tag).collect();
        assert_eq!(tags, [b"cmap", b"glyf", b"head", b"name"]);
        assert_eq!(
            groups(&tables[0].1),
            [[0x20, 0x20, 1], [0x6D, 0x6D, 1], [0x1F600, 0x1F601, 5]]
        );
        assert_eq!(tables[1].1, glyphs);
        assert_eq!(checksum(&adapted), 0xB1B0_AFBA);
        let name = &tables[3].1;
        let postscript: Vec<u8> = "PostScript"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        assert!(name.windows(postscript.len()).any(|w| w == postscript));
    }

    #[test]
    fn refuses_fonts_without_a_format_12_map() {
        let original = font(&[(*b"cmap", vec![0, 0, 0, 0])]);
        assert!(adapt(&original, "Family", "PostScript").is_none());
    }
}
