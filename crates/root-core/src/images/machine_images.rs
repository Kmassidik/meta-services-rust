//! Helper `GET /v1/images` parser and catalog merger (`MachineImages.swift`).

use crate::apps::AppCatalog;
use crate::images::{image_id_regex, ImageCatalog, ImageEntry, ImageState};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

const MAX_IMAGES: usize = 16;
const LONGEST_CAPTION: usize = 200;
const LONGEST_BUILT_AT: usize = 64;

/// One prepared image reported by a helper's `GET /v1/images`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperImage {
    pub id: String,
    pub ready: bool,
}

impl HelperImage {
    pub fn new(id: impl Into<String>, ready: bool) -> Self {
        Self {
            id: id.into(),
            ready,
        }
    }

    pub fn parse(json: Option<&Value>) -> Option<Vec<Self>> {
        let obj = json?.as_object()?;
        if obj.len() != 1 {
            return None;
        }
        let rows = obj.get("images")?.as_array()?;
        if rows.len() > MAX_IMAGES {
            return None;
        }
        let mut out = Vec::with_capacity(rows.len());
        let mut seen = HashSet::with_capacity(rows.len());
        for row in rows {
            let parsed = parse_helper_image_row(row)?;
            if !seen.insert(parsed.id.clone()) {
                return None;
            }
            out.push(parsed);
        }
        Some(out)
    }
}

fn parse_helper_image_row(row: &Value) -> Option<HelperImage> {
    let obj = row.as_object()?;
    let keys_valid = obj.contains_key("id")
        && obj.contains_key("ready")
        && obj.contains_key("built_at")
        && obj.keys().all(|k| matches!(k.as_str(), "id" | "ready" | "built_at" | "caption"));
    if !keys_valid {
        return None;
    }
    if !optional_bounded_str_ok(obj.get("caption"), LONGEST_CAPTION) {
        return None;
    }
    if !required_nullable_str_ok(obj.get("built_at")?, LONGEST_BUILT_AT) {
        return None;
    }
    let id = obj.get("id")?.as_str()?;
    if !image_id_regex().is_match(id) {
        return None;
    }
    let ready = obj.get("ready")?.as_bool()?;
    Some(HelperImage::new(id, ready))
}

fn optional_bounded_str_ok(val: Option<&Value>, max_chars: usize) -> bool {
    let Some(v) = val else {
        return true;
    };
    if v.is_null() {
        return true;
    }
    v.as_str().is_some_and(|s| s.chars().count() <= max_chars)
}

fn required_nullable_str_ok(val: &Value, max_chars: usize) -> bool {
    if val.is_null() {
        return true;
    }
    val.as_str().is_some_and(|s| s.chars().count() <= max_chars)
}

/// Outcome of querying a machine's helper for `/v1/images`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperImagesAnswer {
    Answered(Vec<HelperImage>),
    OldHelper,
    Unreachable,
}

impl HelperImagesAnswer {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Answered(_) => "answered",
            Self::OldHelper => "old_helper",
            Self::Unreachable => "unreachable",
        }
    }

    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable)
    }

    pub fn is_ready(&self, id: &str) -> bool {
        let Self::Answered(images) = self else {
            return false;
        };
        images.iter().find(|img| img.id == id).is_some_and(|img| img.ready)
    }
}

/// Catalog entry merged with one machine's helper readiness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineImage {
    pub id: String,
    pub title: String,
    pub description: String,
    pub state: ImageState,
    pub ready: bool,
    pub available: bool,
    pub reason: Option<String>,
}

/// Merged reply sent to the panel for `GET /api/machines/{id}/images`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineImagesReply {
    pub helper: String,
    pub images: Vec<MachineImage>,
}

impl MachineImagesReply {
    pub const NEEDS_PREPARING: &'static str = "This machine has to prepare the image first";

    pub fn merge(answer: &HelperImagesAnswer, catalog: &[ImageEntry]) -> Self {
        Self {
            helper: answer.key().to_string(),
            images: catalog.iter().map(|e| merge_entry(e, answer)).collect(),
        }
    }
}

fn merge_entry(entry: &ImageEntry, answer: &HelperImagesAnswer) -> MachineImage {
    if AppCatalog::is_app(&entry.id) {
        return merge_app_entry(entry, answer);
    }
    let ready = entry.id == ImageCatalog::BLANK_ID || answer.is_ready(&entry.id);
    let available = entry.is_selectable() && ready;
    let reason = if !entry.is_selectable() {
        entry.reason.clone()
    } else if ready {
        None
    } else {
        Some(MachineImagesReply::NEEDS_PREPARING.to_string())
    };
    MachineImage {
        id: entry.id.clone(),
        title: entry.title.clone(),
        description: entry.description.clone(),
        state: entry.state,
        ready,
        available,
        reason,
    }
}

fn merge_app_entry(entry: &ImageEntry, answer: &HelperImagesAnswer) -> MachineImage {
    let ready = answer.is_ready(&entry.id);
    let reason = if ready {
        None
    } else if answer.is_unreachable() {
        entry.reason.clone()
    } else {
        Some(AppCatalog::OLD_HELPER_REASON.to_string())
    };
    MachineImage {
        id: entry.id.clone(),
        title: entry.title.clone(),
        description: entry.description.clone(),
        state: if ready { ImageState::Ready } else { ImageState::Planned },
        ready,
        available: ready,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_helper_images_strictly_and_merges_with_catalog() {
        assert_eq!(
            HelperImage::parse(Some(&json!({"images": [{"id": "blank", "ready": true, "built_at": null}]}))),
            Some(vec![HelperImage::new("blank", true)])
        );
        for bad in [
            None,
            Some(json!({})),
            Some(json!({"images": "x"})),
            Some(json!({"images": [{"id": "blank", "ready": true}]})),
            Some(json!({"images": [{"id": "Bad Id", "ready": true, "built_at": null}]})),
            Some(json!({"images": [{"id": "blank", "ready": true, "built_at": null}, {"id": "blank", "ready": true, "built_at": null}]})),
            Some(json!({"images": [{"id": "openclaw", "ready": true, "built_at": null, "caption": "x".repeat(201)}]})),
        ] {
            assert_eq!(HelperImage::parse(bad.as_ref()), None);
        }

        let catalog = ImageCatalog::entries();
        for helper in [
            HelperImagesAnswer::OldHelper,
            HelperImagesAnswer::Unreachable,
            HelperImagesAnswer::Answered(vec![]),
        ] {
            let blank = &MachineImagesReply::merge(&helper, catalog).images[0];
            assert!(blank.ready && blank.available && blank.reason.is_none());
        }

        let ready_apps = HelperImagesAnswer::Answered(vec![
            HelperImage::new("openclaw", true),
            HelperImage::new("hermes", true),
        ]);
        let merged = MachineImagesReply::merge(&ready_apps, catalog);
        assert_eq!(merged.images.iter().map(|i| i.available).collect::<Vec<_>>(), vec![true, true, true]);

        let old_merged = MachineImagesReply::merge(&HelperImagesAnswer::OldHelper, catalog);
        assert_eq!(
            old_merged.images[1].reason.as_deref(),
            Some("Update the helper on this machine first")
        );

        let unreachable_merged =
            MachineImagesReply::merge(&HelperImagesAnswer::Unreachable, catalog);
        assert_eq!(
            unreachable_merged.images[1].reason.as_deref(),
            Some("Coming soon: needs the image to be prepared on the machine")
        );

        let evil = HelperImagesAnswer::Answered(vec![HelperImage::new("evil-image", true)]);
        let evil_reply = MachineImagesReply::merge(&evil, catalog);
        assert_eq!(
            evil_reply.images.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec!["blank", "openclaw", "hermes"]
        );
    }
}
