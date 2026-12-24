//! What `perihelion_mesh::glb` leaves out of an artist's `.glb`: the skin, the materials and their
//! images; and the template an artist starts from.

use std::collections::BTreeMap;

use serde_json::{Value, json};

/// Four bones and their weights.
pub type Skin = ([u16; 4], [f32; 4]);

/// A texture as RGBA8.
#[derive(Clone, Debug)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// The first material's factors and images, as glTF defines them.
#[derive(Clone, Debug)]
pub struct Material {
    pub colour: [f32; 4],
    pub roughness: f32,
    pub metal: f32,
    pub emissive: [f32; 3],
    pub colour_map: Option<Image>,
    /// Roughness in G, metal in B.
    pub rough_metal_map: Option<Image>,
    pub normal_map: Option<Image>,
    pub emissive_map: Option<Image>,
}

pub struct Doc {
    json: Value,
    bin: Vec<u8>,
}

impl Doc {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let word = |o: usize| {
            bytes
                .get(o..o + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
                .ok_or("cut short")
        };
        if bytes.get(..4) != Some(b"glTF") {
            return Err("not a glTF binary (.glb)".into());
        }
        let (mut json, mut bin, mut at) = (None, Vec::new(), 12);
        while at + 8 <= bytes.len() {
            let n = word(at)?;
            let body = at
                .checked_add(8 + n)
                .and_then(|e| bytes.get(at + 8..e))
                .ok_or("cut short")?;
            match &bytes[at + 4..at + 8] {
                b"JSON" => json = Some(serde_json::from_slice(body).map_err(|e| e.to_string())?),
                b"BIN\0" => bin = body.to_vec(),
                _ => {}
            }
            at += 8 + n;
        }
        Ok(Self {
            json: json.ok_or("no JSON in it")?,
            bin,
        })
    }

    /// Whether the file was made from the template, and still says so.
    pub fn template(&self) -> bool {
        self.json["asset"]["extras"]["aphelion_template"].is_string()
    }

    fn view(&self, i: u64) -> Option<(&[u8], usize)> {
        let v = &self.json["bufferViews"][usize::try_from(i).ok()?];
        let o = usize::try_from(v["byteOffset"].as_u64().unwrap_or(0)).ok()?;
        let n = usize::try_from(v["byteLength"].as_u64()?).ok()?;
        let stride = usize::try_from(v["byteStride"].as_u64().unwrap_or(0)).ok()?;
        Some((self.bin.get(o..o.checked_add(n)?)?, stride))
    }

    /// A VEC4 accessor's rows: whole numbers as they are, normalised ones 0 to 1.
    fn rows(&self, i: u64) -> Option<Vec<[f32; 4]>> {
        let a = &self.json["accessors"][usize::try_from(i).ok()?];
        let (b, stride) = self.view(a["bufferView"].as_u64()?)?;
        let from = usize::try_from(a["byteOffset"].as_u64().unwrap_or(0)).ok()?;
        let size = match a["componentType"].as_u64()? {
            5121 => 1,
            5123 => 2,
            5126 => 4,
            _ => return None,
        };
        if a["type"] != "VEC4" {
            return None;
        }
        let stride = if stride == 0 { size * 4 } else { stride };
        let norm = a["normalized"].as_bool().unwrap_or(false);
        (0..usize::try_from(a["count"].as_u64()?).ok()?)
            .map(|r| {
                let row = b
                    .get(r.checked_mul(stride)?.checked_add(from)?..)?
                    .get(..size * 4)?;
                let mut o = [0.0; 4];
                for (o, c) in o.iter_mut().zip(row.chunks(size)) {
                    *o = match size {
                        1 => f32::from(c[0]) / if norm { 255.0 } else { 1.0 },
                        2 => {
                            f32::from(u16::from_le_bytes([c[0], c[1]]))
                                / if norm { 65535.0 } else { 1.0 }
                        }
                        _ => f32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                    };
                }
                Some(o)
            })
            .collect()
    }

    /// The skin, a row a vertex, with each joint as the game's bone number (its name's last
    /// number: `bone_3`). `None` when the file has none.
    pub fn skin(&self) -> Result<Option<Vec<Skin>>, String> {
        let nodes = self.json["nodes"].as_array().cloned().unwrap_or_default();
        let skinned: Vec<&Value> = nodes
            .iter()
            .filter(|n| n["mesh"].is_u64() && n["skin"].is_u64())
            .collect();
        let [node] = skinned[..] else {
            return if skinned.is_empty() {
                Ok(None)
            } else {
                Err("several skinned objects: join them into one".into())
            };
        };
        if nodes.iter().filter(|n| n["mesh"].is_u64()).count() > 1 {
            return Err("skinned and unskinned objects together: join them into one".into());
        }
        let at = |v: &Value| {
            v.as_u64()
                .and_then(|x| usize::try_from(x).ok())
                .unwrap_or(usize::MAX)
        };
        let mut bones = Vec::new();
        for j in self.json["skins"][at(&node["skin"])]["joints"]
            .as_array()
            .ok_or("a skin without joints")?
        {
            let name = nodes
                .get(at(j))
                .and_then(|n| n["name"].as_str())
                .unwrap_or("");
            let digits = name
                .rsplit(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap_or("");
            bones.push(digits.parse::<u16>().map_err(|_| {
                format!("bone \"{name}\": name bones as the template does (bone_3), the number being the game's")
            })?);
        }
        let mut out = Vec::new();
        for p in self.json["meshes"][at(&node["mesh"])]["primitives"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let get = |k: &str| {
                p["attributes"][k]
                    .as_u64()
                    .and_then(|i| self.rows(i))
                    .ok_or_else(|| format!("the skin's {k} can't be read"))
            };
            let (j, w) = (get("JOINTS_0")?, get("WEIGHTS_0")?);
            if p["attributes"]["JOINTS_1"].is_u64() {
                return Err("more than four bones on a vertex: limit them to four".into());
            }
            for (j, w) in j.iter().zip(&w) {
                let mut b = [0u16; 4];
                for k in 0..4 {
                    if w[k] > 0.0 {
                        b[k] = *bones
                            .get(j[k] as usize)
                            .ok_or("a joint past the skin's own")?;
                    }
                }
                out.push((b, *w));
            }
        }
        Ok(Some(out))
    }

    fn image(&self, tex: &Value) -> Result<Option<Image>, String> {
        let Some(t) = tex["index"].as_u64() else {
            return Ok(None);
        };
        if tex["texCoord"].as_u64().unwrap_or(0) != 0 {
            return Err("a texture on a second UV map: the game has one".into());
        }
        let at = |v: &Value| {
            v.as_u64()
                .and_then(|x| usize::try_from(x).ok())
                .unwrap_or(usize::MAX)
        };
        let img = &self.json["images"][at(&self.json["textures"][at(&json!(t))]["source"])];
        let name = img["name"].as_str().unwrap_or("a texture");
        let (b, _) = img["bufferView"]
            .as_u64()
            .and_then(|v| self.view(v))
            .ok_or_else(|| format!("{name}: images must be inside the .glb"))?;
        if !b.starts_with(b"\x89PNG") {
            return Err(format!(
                "{name}: export images as PNG (glTF export, Images: PNG)"
            ));
        }
        let mut d = png::Decoder::new(std::io::Cursor::new(b));
        d.set_transformations(
            png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
        );
        let mut r = d.read_info().map_err(|e| format!("{name}: {e}"))?;
        let mut buf = vec![0; r.output_buffer_size().ok_or("an image too large")?];
        let i = r.next_frame(&mut buf).map_err(|e| format!("{name}: {e}"))?;
        buf.truncate(i.buffer_size());
        let rgba = match i.color_type {
            png::ColorType::Rgba => buf,
            png::ColorType::GrayscaleAlpha => buf
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[0], p[0], p[1]])
                .collect(),
            c => return Err(format!("{name}: {c:?} isn't read")),
        };
        Ok(Some(Image {
            w: i.width,
            h: i.height,
            rgba,
        }))
    }

    /// The model's material; an error when it has more than one, since the game draws a surface
    /// with one set of textures.
    pub fn material(&self) -> Result<Option<Material>, String> {
        let m = match self.json["materials"].as_array().map(Vec::as_slice) {
            None | Some([]) => return Ok(None),
            Some([m]) => m,
            Some(m) => {
                return Err(format!(
                    "{} materials: a surface has one, so bake them together",
                    m.len()
                ));
            }
        };
        let pbr = &m["pbrMetallicRoughness"];
        let num = |v: &Value, d: f32| v.as_f64().map_or(d, |x| x as f32);
        let c = &pbr["baseColorFactor"];
        let e = &m["emissiveFactor"];
        let glow = num(
            &m["extensions"]["KHR_materials_emissive_strength"]["emissiveStrength"],
            1.0,
        );
        Ok(Some(Material {
            colour: [0, 1, 2, 3].map(|k| num(&c[k], 1.0)),
            roughness: num(&pbr["roughnessFactor"], 1.0),
            metal: num(&pbr["metallicFactor"], 1.0),
            emissive: [0, 1, 2].map(|k| num(&e[k], 0.0) * glow),
            colour_map: self.image(&pbr["baseColorTexture"])?,
            rough_metal_map: self.image(&pbr["metallicRoughnessTexture"])?,
            normal_map: self.image(&m["normalTexture"])?,
            emissive_map: self.image(&m["emissiveTexture"])?,
        }))
    }
}

/// A mesh to write as a `.glb`: a template, or a test's own shape.
#[derive(Default)]
pub struct Shape {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub skin: Option<Vec<Skin>>,
    pub indices: Vec<u32>,
}

/// `s` as a `.glb`, its bones as joints named `bone_<number>` in the middle of what they move.
/// `material` is glTF's own JSON; `images` its PNGs, in the order its textures number them.
pub fn write(
    s: &Shape,
    name: &str,
    template: bool,
    material: Option<Value>,
    images: &[Vec<u8>],
) -> Vec<u8> {
    let (mut bin, mut views, mut accessors) = (Vec::<u8>::new(), Vec::new(), Vec::new());
    let mut add = |b: Vec<u8>, count: usize, kind: &str, component: u32, bounds: Value| {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        views.push(json!({ "buffer": 0, "byteOffset": bin.len(), "byteLength": b.len() }));
        bin.extend(b);
        if count > 0 {
            let mut a = json!({ "bufferView": views.len() - 1, "componentType": component, "count": count, "type": kind });
            if let Some([lo, hi]) = bounds.as_array().map(Vec::as_slice) {
                a["min"] = lo.clone();
                a["max"] = hi.clone();
            }
            accessors.push(a);
        }
        (views.len() - 1, accessors.len().wrapping_sub(1))
    };
    let floats =
        |v: &mut dyn Iterator<Item = f32>| v.flat_map(f32::to_le_bytes).collect::<Vec<u8>>();
    let n = s.positions.len();
    let bound = |f: fn(f32, f32) -> f32, start: f32| {
        [0, 1, 2].map(|k| s.positions.iter().map(|p| p[k]).fold(start, f))
    };
    let limits = json!([bound(f32::min, f32::MAX), bound(f32::max, f32::MIN)]);
    let mut attributes = json!({
        "POSITION": add(floats(&mut s.positions.iter().flatten().copied()), n, "VEC3", 5126, limits).1,
        "NORMAL": add(floats(&mut s.normals.iter().flatten().copied()), n, "VEC3", 5126, Value::Null).1,
    });
    if s.uvs.len() == n {
        attributes["TEXCOORD_0"] = add(
            floats(&mut s.uvs.iter().flatten().copied()),
            n,
            "VEC2",
            5126,
            Value::Null,
        )
        .1
        .into();
    }
    let mut nodes = vec![json!({ "name": name, "mesh": 0 })];
    let mut roots = vec![0];
    let mut skins = Vec::new();
    if let Some(skin) = &s.skin {
        // Each bone's joint, at the mean of the points it moves.
        let mut bones: BTreeMap<u16, ([f32; 3], f32)> = BTreeMap::new();
        for ((b, w), p) in skin.iter().zip(&s.positions) {
            for k in 0..4 {
                if w[k] > 0.0 {
                    let e = bones.entry(b[k]).or_default();
                    for c in 0..3 {
                        e.0[c] += p[c] * w[k];
                    }
                    e.1 += w[k];
                }
            }
        }
        let order: Vec<u16> = bones.keys().copied().collect();
        let joint = |b: u16| order.iter().position(|&x| x == b).unwrap_or(0) as u16;
        let j = skin
            .iter()
            .flat_map(|(b, w)| [0, 1, 2, 3].map(|k| if w[k] > 0.0 { joint(b[k]) } else { 0 }));
        attributes["JOINTS_0"] = add(
            j.flat_map(u16::to_le_bytes).collect(),
            n,
            "VEC4",
            5123,
            Value::Null,
        )
        .1
        .into();
        attributes["WEIGHTS_0"] = add(
            floats(&mut skin.iter().flat_map(|x| x.1)),
            n,
            "VEC4",
            5126,
            Value::Null,
        )
        .1
        .into();
        let mut inverse = Vec::new();
        for (b, (sum, w)) in &bones {
            let at = sum.map(|x| x / w);
            roots.push(nodes.len());
            nodes.push(json!({ "name": format!("bone_{b}"), "translation": at }));
            inverse.extend([
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -at[0], -at[1], -at[2],
                1.0,
            ]);
        }
        let m = add(
            floats(&mut inverse.into_iter()),
            bones.len(),
            "MAT4",
            5126,
            Value::Null,
        )
        .1;
        skins.push(
            json!({ "joints": (1..=bones.len()).collect::<Vec<_>>(), "inverseBindMatrices": m }),
        );
        nodes[0]["skin"] = 0.into();
    }
    let i = add(
        s.indices.iter().flat_map(|i| i.to_le_bytes()).collect(),
        s.indices.len(),
        "SCALAR",
        5125,
        Value::Null,
    )
    .1;
    let mut primitive = json!({ "attributes": attributes, "indices": i, "mode": 4 });
    let pictures: Vec<Value> = images.iter().map(|b| json!({ "bufferView": add(b.clone(), 0, "", 0, Value::Null).0, "mimeType": "image/png" })).collect();
    let mut doc = json!({
        "asset": { "version": "2.0", "generator": "model-pack" },
        "scene": 0,
        "scenes": [{ "nodes": roots }],
        "nodes": nodes,
    });
    if template {
        doc["asset"]["extras"] = json!({ "aphelion_template": name });
    }
    if !skins.is_empty() {
        doc["skins"] = skins.into();
    }
    if let Some(m) = material {
        primitive["material"] = 0.into();
        doc["materials"] = json!([m]);
    }
    if !pictures.is_empty() {
        doc["textures"] = (0..pictures.len())
            .map(|i| json!({ "source": i }))
            .collect();
        doc["images"] = pictures.into();
    }
    doc["meshes"] = json!([{ "name": name, "primitives": [primitive] }]);
    doc["accessors"] = accessors.into();
    doc["bufferViews"] = views.into();
    doc["buffers"] = json!([{ "byteLength": bin.len().next_multiple_of(4) }]);
    let mut text = doc.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    bin.resize(bin.len().next_multiple_of(4), 0);
    let mut out = Vec::new();
    out.extend(b"glTF");
    for x in [2, 28 + text.len() + bin.len(), text.len()] {
        out.extend((x as u32).to_le_bytes());
    }
    out.extend(b"JSON");
    out.extend(text);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(bin);
    out
}
