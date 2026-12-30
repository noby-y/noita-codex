//! Nearest-neighbor pixel-art sprite texture cache supporting direct PNGs and XML `<Sprite>` sheets.

use crate::db::IndexedEntity;
use crate::vfs::LayeredVfs;
use crate::xml_tolerant::parse_file;
use egui::{ColorImage, TextureHandle, TextureOptions};
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct SpriteKey {
    path: String,
    crop: Option<(u32, u32, u32, u32)>,
}

/// Bounded FIFO-evicting GPU texture cache keyed by VFS virtual path and sprite-sheet crop rectangle.
pub struct SpriteCache {
    textures: HashMap<SpriteKey, Option<TextureHandle>>,
    order: VecDeque<SpriteKey>,
    capacity: usize,
}

impl Default for SpriteCache {
    fn default() -> Self {
        Self::new(512)
    }
}

impl SpriteCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            textures: HashMap::new(),
            order: VecDeque::new(),
            capacity,
        }
    }

    pub fn clear(&mut self) {
        self.textures.clear();
        self.order.clear();
    }

    pub fn get_entity_sprite(
        &mut self,
        ctx: &egui::Context,
        vfs: Option<&LayeredVfs>,
        ent: &IndexedEntity,
    ) -> Option<TextureHandle> {
        let vfs = vfs?;
        let candidate = find_entity_sprite_path(ent)?;
        self.get_sprite(ctx, vfs, &candidate)
    }

    pub fn get_sprite(
        &mut self,
        ctx: &egui::Context,
        vfs: &LayeredVfs,
        virtual_path: &str,
    ) -> Option<TextureHandle> {
        let trimmed = virtual_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let resolved_spec = if trimmed.ends_with(".xml") {
            resolve_xml_sprite_spec(vfs, trimmed)?
        } else {
            SpriteKey {
                path: trimmed.to_string(),
                crop: None,
            }
        };

        if let Some(cached) = self.textures.get(&resolved_spec) {
            return cached.clone();
        }

        let handle = load_texture_from_vfs(ctx, vfs, &resolved_spec);
        if self.order.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.textures.remove(&oldest);
            }
        }
        self.order.push_back(resolved_spec.clone());
        self.textures.insert(resolved_spec, handle.clone());
        handle
    }
}

pub fn find_entity_sprite_path(ent: &IndexedEntity) -> Option<String> {
    for comp in &ent.components {
        if comp.comp_type == "ItemComponent" {
            if let Some(a) = comp.attrs.iter().find(|a| a.path == "ui_sprite") {
                let s = a.value.display_str();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    for comp in &ent.components {
        if comp.comp_type == "SpriteComponent" {
            if let Some(a) = comp.attrs.iter().find(|a| a.path == "image_file") {
                let s = a.value.display_str();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    for comp in &ent.components {
        if comp.comp_type == "PhysicsImageShapeComponent" {
            if let Some(a) = comp.attrs.iter().find(|a| a.path == "image_file") {
                let s = a.value.display_str();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    None
}

fn resolve_xml_sprite_spec(vfs: &LayeredVfs, xml_virtual_path: &str) -> Option<SpriteKey> {
    let disk = vfs.resolve_virtual(xml_virtual_path)?;
    let root = parse_file(&disk).ok()?;
    if root.tag != "Sprite" {
        return None;
    }
    let raw_filename = root.get("filename")?.trim().to_string();
    if raw_filename.is_empty() {
        return None;
    }
    let filename = if vfs.resolve_virtual(&raw_filename).is_some()
        || raw_filename.contains('/')
        || raw_filename.contains('\\')
    {
        raw_filename
    } else if let Some((dir, _)) = xml_virtual_path.replace('\\', "/").rsplit_once('/') {
        let sib = format!("{dir}/{raw_filename}");
        if vfs.resolve_virtual(&sib).is_some() {
            sib
        } else {
            raw_filename
        }
    } else {
        raw_filename
    };
    let default_anim = root.get("default_animation").unwrap_or("");
    let anim = root
        .children
        .iter()
        .find(|c| c.tag == "RectAnimation" && c.get("name") == Some(default_anim))
        .or_else(|| root.children.iter().find(|c| c.tag == "RectAnimation"));

    let crop = anim.and_then(|a| {
        let px = a.get("pos_x").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let py = a.get("pos_y").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let fw = a.get("frame_width").and_then(|s| s.parse::<u32>().ok())?;
        let fh = a.get("frame_height").and_then(|s| s.parse::<u32>().ok())?;
        if fw > 0 && fh > 0 {
            Some((px, py, fw, fh))
        } else {
            None
        }
    });

    Some(SpriteKey {
        path: filename,
        crop,
    })
}

fn load_texture_from_vfs(
    ctx: &egui::Context,
    vfs: &LayeredVfs,
    spec: &SpriteKey,
) -> Option<TextureHandle> {
    let disk_path = vfs.resolve_virtual(&spec.path)?;
    let bytes = std::fs::read(&disk_path).ok()?;
    let mut img = image::load_from_memory(&bytes).ok()?;
    if let Some((x, y, w, h)) = spec.crop {
        let max_w = img.width().saturating_sub(x);
        let max_h = img.height().saturating_sub(y);
        if max_w > 0 && max_h > 0 {
            img = img.crop_imm(x, y, w.min(max_w), h.min(max_h));
        }
    }
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color_image = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Some(ctx.load_texture(
        format!("sprite:{}:{:?}", spec.path, spec.crop),
        color_image,
        TextureOptions::NEAREST,
    ))
}

pub fn fit_sprite_size(tex: &TextureHandle, max_extent: f32) -> egui::Vec2 {
    let raw = tex.size_vec2();
    let max_side = raw.x.max(raw.y);
    if max_side <= 0.0 || !max_side.is_finite() {
        return egui::Vec2::splat(max_extent);
    }
    raw * (max_extent / max_side)
}

