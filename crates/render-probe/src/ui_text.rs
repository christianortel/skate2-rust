//! Private metadata recovery and explicitly experimental bitmap text asset layout.
//! Bitmap metadata layout research is attributed with the UI toolkit notice in
//! licenses/SK8-Engine-UI-MIT.txt; the language key directory is checked directly.
use crate::{
    Result, sha256,
    ui_assets::{Draw, Texture, UiScene, Vertex, parse_rx2, transform},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn le32(bytes: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(
        bytes
            .get(at..at + 4)
            .ok_or("truncated language field")?
            .try_into()
            .unwrap(),
    ) as usize)
}
fn language(bytes: &[u8]) -> Result<BTreeMap<u32, (usize, String)>> {
    if bytes.len() < 36
        || le32(bytes, 0)? != 0x39000
        || le32(bytes, 4)? != bytes.len() - 8
        || le32(bytes, 12)? != 28
    {
        return Err("unsupported language table header".into());
    }
    let count = le32(bytes, 8)?;
    let last_record = le32(bytes, 16)?;
    if count > 65536 || last_record != 28 + count * 8 || bytes.get(28..36) != Some(&[0; 8]) {
        return Err("language directory count/sentinel mismatch".into());
    }
    let pool = last_record + 8;
    if pool > bytes.len() {
        return Err("language string pool outside file".into());
    }
    let mut result = BTreeMap::new();
    for i in 1..=count {
        let at = 28 + i * 8;
        let key = le32(bytes, at)? as u32;
        let string = pool
            .checked_add(le32(bytes, at + 4)?)
            .ok_or("language offset overflow")?;
        let tail = bytes
            .get(string..)
            .ok_or("language string pointer outside file")?;
        let end = tail
            .iter()
            .take(65537)
            .position(|b| *b == 0)
            .ok_or("unbounded language string")?;
        let text = tail[..end].iter().map(|b| char::from(*b)).collect();
        if key == 0 || result.insert(key, (string, text)).is_some() {
            return Err("duplicate/sentinel language key".into());
        }
    }
    Ok(result)
}
pub fn inspect_language(labels: &[u8], values: &[u8]) -> Result<Value> {
    let l = language(labels)?;
    let v = language(values)?;
    if l.keys().ne(v.keys()) {
        return Err("language label/value key sets differ".into());
    }
    let mut names = std::collections::BTreeSet::new();
    let mut entries = Vec::new();
    for (key, (label_offset, label)) in &l {
        if !names.insert(label) {
            return Err("duplicate language label".into());
        }
        let (value_offset, value) = &v[key];
        entries.push(json!({"key":format!("{key:08x}"),"label_offset":label_offset,"label":label,"value_offset":value_offset,"value":value}));
    }
    Ok(
        json!({"format":"skate2-language-key-map-v1","labels_sha256":sha256(labels),"values_sha256":sha256(values),"encoding":"latin1-byte-preserving; runtime decoding still requires verification","lookup":"matching original 32-bit keys, never zipped string-pool positions","entries":entries}),
    )
}
fn fields(bytes: &[u8]) -> Result<BTreeMap<String, String>> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| "font metadata is not supported UTF8/ASCII")?;
    let mut fields = BTreeMap::<String, String>::new();
    let mut current = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some((key, value)) = line.split_once(':') {
            if !key.bytes().all(|b| b.is_ascii_alphanumeric())
                || fields.insert(key.into(), value.trim().into()).is_some()
            {
                return Err("invalid/duplicate font field".into());
            }
            current = Some(key.to_string());
        } else {
            let key = current.as_ref().ok_or("font continuation without field")?;
            let value = fields.get_mut(key).unwrap();
            value.push(' ');
            value.push_str(line);
        }
    }
    Ok(fields)
}
fn records(value: &str, width: usize) -> Result<Vec<Vec<i32>>> {
    let mut rows = Vec::new();
    let mut declared = 0;
    for (index, chunk) in value.split(',').enumerate() {
        let mut row = chunk
            .split_whitespace()
            .map(str::parse::<i32>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| "invalid font integer")?;
        if index == 0 {
            if row.is_empty() {
                return Err("missing font count".into());
            }
            declared = row.remove(0);
        }
        if row.len() != width {
            return Err("font record has wrong field count".into());
        }
        rows.push(row);
        if rows.len() > 65536 {
            return Err("font record budget exceeded".into());
        }
    }
    if declared < 0 || rows.len() != declared as usize {
        return Err("font record count mismatch".into());
    }
    Ok(rows)
}
pub fn inspect_font(metadata: &[u8], rx2: &[u8]) -> Result<Value> {
    let f = fields(metadata)?;
    let field = |name: &str| {
        f.get(name)
            .ok_or_else(|| format!("missing font field {name}"))
    };
    if field("Version")? != "3" {
        return Err("unsupported bitmap font version".into());
    }
    let glyphs = records(field("GlyphMetricsMap")?, 9)?;
    let chars = records(field("CharMapSet")?, 2)?;
    let kern = if let Some(value) = f.get("KerningMap") {
        records(value, 3)?
    } else {
        Vec::new()
    };
    let textures = parse_rx2(rx2)?;
    let mut glyph_ids = std::collections::BTreeSet::new();
    let mut character_ids = std::collections::BTreeSet::new();
    for g in &glyphs {
        if g[0] < 0 || !glyph_ids.insert(g[0]) || g[1] < 0 || g[4] < 0 || g[5] < 0 || g[8] < 0 {
            return Err("invalid/duplicate glyph".into());
        }
        let texture = textures
            .get(g[1] as usize)
            .ok_or("font texture index unresolved")?;
        let left = i64::from(g[2]) + i64::from(g[6]);
        let top = i64::from(g[3]) - i64::from(g[7]);
        if g[4] > 0
            && g[5] > 0
            && (left < 0
                || top < 0
                || left + i64::from(g[4]) > i64::from(texture.width)
                || top + i64::from(g[5]) > i64::from(texture.height))
        {
            return Err("font glyph rectangle outside atlas".into());
        }
    }
    for c in &chars {
        // The shipped font repeats Unicode noncharacter 0xffff for unassigned
        // slots. Preserve those rows as metadata; never use them as a fallback.
        if c[0] < 0 || (c[0] != 0xffff && !character_ids.insert(c[0])) || !glyph_ids.contains(&c[1])
        {
            return Err("invalid font character map".into());
        }
    }
    for k in &kern {
        if !glyph_ids.contains(&k[0]) || !glyph_ids.contains(&k[1]) {
            return Err("kerning references unknown glyph".into());
        }
    }
    let metrics: BTreeMap<_, _> = f
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "GlyphMetricsMap" | "CharMapSet" | "KerningMap"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Ok(
        json!({"format":"skate2-bitmap-font-metadata-v1","metadata_sha256":sha256(metadata),"rx2_sha256":sha256(rx2),"family":field("Family")?,"metrics":metrics,"glyph_columns":["id","texture","x","y","width","height","bearing_x","bearing_y","advance_x"],"glyphs":glyphs,"character_columns":["codepoint","glyph"],"characters":chars,"kerning_columns":["left_glyph","right_glyph","adjust_x"],"kerning":kern,"textures":textures,"limitation":"Metadata/atlas decoded only. APT font selection, shaping, scale, wrapping and baseline placement need runtime/reference verification."}),
    )
}

/// Lay out only the original localized initial text, never an invented script
/// result. This asset inspector is independent of constructor execution.
/// The original bitmap Baseline is used; APT-to-bitmap scaling still awaits a
/// captured EAText draw. Unsupported wrapping, missing glyphs and clipping fail.
pub fn add_initial_text(
    scene: &mut UiScene,
    labels: &[u8],
    values: &[u8],
    metadata: &[u8],
    rx2: &[u8],
) -> Result<()> {
    if !scene.text_layout.is_empty() {
        return Err("scene already contains text layout".into());
    }
    let language = inspect_language(labels, values)?;
    let font = inspect_font(metadata, rx2)?;
    let entries = language["entries"]
        .as_array()
        .ok_or("missing language entries")?;
    let texts: BTreeMap<_, _> = entries
        .iter()
        .map(|e| (e["label"].as_str().unwrap(), e))
        .collect();
    let metric = |name: &str| -> Result<f32> {
        let value: f32 = font["metrics"][name]
            .as_str()
            .ok_or_else(|| format!("missing font metric {name}"))?
            .parse()
            .map_err(|_| "invalid font float")?;
        if !value.is_finite() {
            return Err("nonfinite font metric".into());
        }
        Ok(value)
    };
    let ascent = metric("Ascent")?;
    let baseline = metric("Baseline")?;
    let line_height = metric("LineHeight")?;
    if ascent <= 0. || baseline <= 0. || line_height <= 0. {
        return Err("nonpositive font vertical metric".into());
    }
    let glyphs: Vec<Vec<i32>> =
        serde_json::from_value(font["glyphs"].clone()).map_err(|e| e.to_string())?;
    let chars: Vec<Vec<i32>> =
        serde_json::from_value(font["characters"].clone()).map_err(|e| e.to_string())?;
    let kerning: Vec<Vec<i32>> =
        serde_json::from_value(font["kerning"].clone()).map_err(|e| e.to_string())?;
    let glyphs: BTreeMap<_, _> = glyphs.iter().map(|g| (g[0], g)).collect();
    let chars: BTreeMap<_, _> = chars
        .iter()
        .filter(|c| c[0] != 65535)
        .map(|c| (c[0], c[1]))
        .collect();
    let kern: BTreeMap<_, _> = kerning.iter().map(|k| ((k[0], k[1]), k[2])).collect();
    let atlas: Vec<Texture> =
        serde_json::from_value(font["textures"].clone()).map_err(|e| e.to_string())?;
    let texture_base = scene.textures.len();
    let mut draws = Vec::new();
    let mut reports = Vec::new();
    for node in &scene.nodes {
        let Some(field) = &node.text else { continue };
        if field.font_family != font["family"].as_str().ok_or("missing font family")? {
            return Err(format!("font family mismatch at {}", node.path));
        }
        if !field.variable.is_empty() {
            return Err(format!(
                "variable-bound text is unresolved at {}",
                node.path
            ));
        }
        if !field.height.is_finite() || field.height <= 0. || field.alignment > 2 {
            return Err("invalid height or unsupported text alignment".into());
        }
        let entry = texts.get(field.initial_text.as_str()).ok_or_else(|| {
            format!(
                "initial text label has no original localization key at {}",
                node.path
            )
        })?;
        let text = entry["value"].as_str().unwrap();
        if text.chars().any(char::is_control) {
            return Err("multi-line/control text requires native layout recovery".into());
        }
        let scale = field.height / ascent;
        let mut positioned = Vec::new();
        let mut pen = 0.;
        let mut previous = None;
        for ch in text.chars() {
            let id = *chars
                .get(&(ch as i32))
                .ok_or_else(|| format!("font lacks original codepoint U+{:04X}", ch as u32))?;
            let glyph = glyphs[&id];
            let adjustment = previous
                .and_then(|p| kern.get(&(p, id)))
                .copied()
                .unwrap_or(0) as f32
                * scale;
            pen += adjustment;
            positioned.push((ch, id, glyph, pen, adjustment));
            pen += glyph[8] as f32 * scale;
            previous = Some(id);
        }
        let [xmin, ymin, xmax, ymax] = field.bounds;
        let usable = xmax - xmin - 4.;
        if usable <= 0. || ymax - ymin <= 4. || !pen.is_finite() || pen > usable {
            return Err(format!(
                "text requires unsupported wrapping/overflow at {}",
                node.path
            ));
        }
        let origin_x = xmin
            + 2.
            + match field.alignment {
                0 => 0.,
                1 => usable - pen,
                2 => (usable - pen) * 0.5,
                _ => unreachable!(),
            };
        let baseline_y = ymin + 2. + baseline * scale;
        let mut glyph_report = Vec::new();
        for (ch, id, glyph, pen_x, adjustment) in positioned {
            let [left, top] = [
                origin_x + pen_x + glyph[6] as f32 * scale,
                baseline_y - glyph[7] as f32 * scale,
            ];
            let [right, bottom] = [
                left + glyph[4] as f32 * scale,
                top + glyph[5] as f32 * scale,
            ];
            let texture = &atlas[glyph[1] as usize];
            let atlas_left = (i64::from(glyph[2]) + i64::from(glyph[6])) as f32;
            let atlas_top = (i64::from(glyph[3]) - i64::from(glyph[7])) as f32;
            glyph_report.push(json!({"codepoint":ch as u32,"glyph":id,"pen_x":pen_x,"kerning_x":adjustment,"advance_x":glyph[8] as f32*scale,"local_bounds":[left,top,right,bottom],"atlas_bounds":[atlas_left,atlas_top,atlas_left+glyph[4] as f32,atlas_top+glyph[5] as f32],"texture_index":texture_base+glyph[1] as usize}));
            if glyph[4] == 0 || glyph[5] == 0 {
                continue;
            }
            if left < xmin || top < ymin || right > xmax || bottom > ymax {
                return Err(format!(
                    "text needs unsupported field clipping at {}",
                    node.path
                ));
            }
            let u0 = atlas_left / texture.width as f32;
            let v0 = atlas_top / texture.height as f32;
            let u1 = (atlas_left + glyph[4] as f32) / texture.width as f32;
            let v1 = (atlas_top + glyph[5] as f32) / texture.height as f32;
            let corners = [
                ([left, top], [u0, v0]),
                ([right, top], [u1, v0]),
                ([right, bottom], [u1, v1]),
                ([left, bottom], [u0, v1]),
            ];
            let vertices = [0, 1, 2, 0, 2, 3]
                .iter()
                .map(|&i| Vertex {
                    position: transform(node.matrix, corners[i].0),
                    uv: corners[i].1,
                })
                .collect();
            let color = field.color_argb.to_be_bytes();
            let color = [
                color[1] as f32 / 255. * node.color[0],
                color[2] as f32 / 255. * node.color[1],
                color[3] as f32 / 255. * node.color[2],
                color[0] as f32 / 255. * node.color[3],
            ];
            draws.push(Draw {
                instance_path: node.path.clone(),
                source_kind: "bitmap-font-glyph".into(),
                character: node.character,
                shape_offset: 0,
                unit_offset: id as usize,
                placement_offsets: node.placement_offsets.clone(),
                world_matrix: node.matrix,
                color,
                texture: Some(texture_base + glyph[1] as usize),
                wrapped: false,
                vertices,
            });
        }
        reports.push(json!({"instance_path":node.path,"character":node.character,"character_offset":node.character_offset,"label":field.initial_text,"localized_text":text,"localization_key":entry["key"],"localization_value_offset":entry["value_offset"],"font_family":field.font_family,"bounds":field.bounds,"alignment":field.alignment,"original_font_height":field.height,"scale":scale,"original_bitmap_ascent":ascent,"original_bitmap_baseline":baseline,"original_bitmap_line_height":line_height,"baseline_y":baseline_y,"advance":pen,"glyphs":glyph_report,"state_source":"original localized initial text only; no constructor result or native callback is assumed","layout_policy":"explicit experimental bitmap baseline, height/ascent scale, 2-pixel field inset; EAText parity unverified"}));
    }
    if reports.is_empty() {
        return Err("no recovered initial text fields".into());
    }
    scene.draws.extend(draws);
    let order: BTreeMap<_, _> = scene
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.path.as_str(), i))
        .collect();
    scene.draws.sort_by_key(|d| {
        order
            .get(d.instance_path.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });
    scene.textures.extend(atlas);
    scene.text_layout = reports;
    for node in &scene.nodes {
        if node.text.is_some() {
            let prefix = format!("character {} kind 2:", node.character);
            scene.unresolved.retain(|item| !item.starts_with(&prefix));
            scene.unresolved.push(format!("character {}: initial localized glyphs recovered; live text state and EAText draw parity unresolved",node.character));
        }
    }
    for (name, bytes) in [
        ("language_labels", labels),
        ("language_values", values),
        ("bitmap_font", metadata),
        ("font_rx2", rx2),
    ] {
        scene.inputs_sha256.insert(name.into(), sha256(bytes));
    }
    scene.assumptions.push("Initial localized text is an independent asset pass. Constructor execution, native localization callbacks, font shader, baseline/scale and original-frame parity remain unproven; no system font or replacement text is used.".into());
    scene.original_frame_parity = false;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn table(entries: &[(u32, &str)]) -> Vec<u8> {
        let pool = 28 + (entries.len() + 1) * 8;
        let mut bytes = vec![0; pool];
        for (i, (key, value)) in entries.iter().enumerate() {
            let at = 36 + i * 8;
            bytes[at..at + 4].copy_from_slice(&key.to_le_bytes());
            let offset = (bytes.len() - pool) as u32;
            bytes[at + 4..at + 8].copy_from_slice(&offset.to_le_bytes());
            bytes.extend(value.as_bytes());
            bytes.push(0);
        }
        for (at, value) in [
            (0, 0x39000),
            (4, (bytes.len() - 8) as u32),
            (8, entries.len() as u32),
            (12, 28),
            (16, (pool - 8) as u32),
        ] {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
    #[test]
    fn language_uses_keys_not_pool_position_and_rejects_pointer_damage() {
        let labels = table(&[(1, "FIRST"), (2, "SECOND")]);
        let values = table(&[(2, "second"), (1, "first")]);
        let report = inspect_language(&labels, &values).unwrap();
        assert_eq!(report["entries"][0]["value"], "first");
        let mut broken = values.clone();
        broken[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(inspect_language(&labels, &broken).is_err());
        assert!(inspect_language(&labels, &table(&[(3, "third")])).is_err());
    }
    #[test]
    fn font_records_require_counts_and_fields() {
        assert!(records("2 0 1,2 3", 2).is_ok());
        assert!(records("3 0 1,2 3", 2).is_err());
        assert!(records("1 0", 2).is_err());
        assert!(fields(b"Version: 3\nVersion: 3").is_err());
    }
}
