//! Parent-owned VM image & app catalog (`ImageCatalog.swift`).

use regex::Regex;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use std::sync::OnceLock;

pub fn image_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9][a-z0-9-]{0,31}\z").expect("image id regex"))
}

/// Availability state of a catalog image entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageState {
    Ready,
    Planned,
}

/// One entry in the parent's image catalog (`pinned_version` and `sha256` never leave the parent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageEntry {
    pub id: String,
    pub title: String,
    pub description: String,
    pub state: ImageState,
    pub reason: Option<String>,
    pub pinned_version: Option<String>,
    pub sha256: Option<String>,
}

impl ImageEntry {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        description: impl Into<String>,
        state: ImageState,
        reason: Option<String>,
        pinned_version: Option<String>,
        sha256: Option<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: description.into(),
            state,
            reason,
            pinned_version,
            sha256,
        }
    }

    pub fn is_selectable(&self) -> bool {
        self.state == ImageState::Ready
    }
}

impl Serialize for ImageEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("ImageEntry", 5)?;
        s.serialize_field("id", &self.id)?;
        s.serialize_field("title", &self.title)?;
        s.serialize_field("description", &self.description)?;
        s.serialize_field("state", &self.state)?;
        s.serialize_field("reason", &self.reason)?;
        s.end()
    }
}

/// Refusal when choosing an unknown or planned catalog image.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImageChoiceError {
    #[error("unknown image")]
    Unknown,
    #[error("{reason}")]
    NotAvailable { reason: String },
}

/// Built-in image/app catalog owned by the parent.
pub struct ImageCatalog;

impl ImageCatalog {
    pub const BLANK_ID: &'static str = "blank";
    pub const COMING_SOON: &'static str = "Coming soon: needs the image to be prepared on the machine";
    pub const WAITING_FOR_PIN: &'static str = "Waiting for a pinned release and checksum";

    pub fn entries() -> &'static [ImageEntry] {
        static ENTRIES: OnceLock<Vec<ImageEntry>> = OnceLock::new();
        ENTRIES.get_or_init(|| {
            vec![
                ImageEntry::new(
                    Self::BLANK_ID,
                    "Blank (plain Ubuntu)",
                    "Ubuntu 24.04 with the usual server tools. Nothing else.",
                    ImageState::Ready,
                    None,
                    None,
                    None,
                ),
                ImageEntry::new(
                    "openclaw",
                    "OpenClaw",
                    "Blank, plus the OpenClaw assistant, installed right after the VM starts.",
                    ImageState::Planned,
                    Some(Self::COMING_SOON.to_string()),
                    None,
                    None,
                ),
                ImageEntry::new(
                    "hermes",
                    "Hermes",
                    "Blank, plus the Hermes assistant, installed right after the VM starts.",
                    ImageState::Planned,
                    Some(Self::WAITING_FOR_PIN.to_string()),
                    None,
                    None,
                ),
            ]
        })
    }

    pub fn entry<'a>(id: &str, catalog: &'a [ImageEntry]) -> Option<&'a ImageEntry> {
        catalog.iter().find(|e| e.id == id)
    }

    pub fn choose<'a>(
        id: Option<&str>,
        catalog: &'a [ImageEntry],
    ) -> Result<&'a ImageEntry, ImageChoiceError> {
        let target = id.unwrap_or(Self::BLANK_ID);
        let Some(found) = Self::entry(target, catalog) else {
            return Err(ImageChoiceError::Unknown);
        };
        if !found.is_selectable() {
            let reason = found
                .reason
                .clone()
                .unwrap_or_else(|| Self::COMING_SOON.to_string());
            return Err(ImageChoiceError::NotAvailable { reason });
        }
        Ok(found)
    }

    pub fn helper_bundle(id: &str, catalog: &[ImageEntry]) -> Option<String> {
        if id == Self::BLANK_ID {
            return None;
        }
        let found = Self::entry(id, catalog)?;
        found.is_selectable().then(|| found.id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_entries_serialization_and_selection() {
        let catalog = ImageCatalog::entries();
        let ids: Vec<&str> = catalog.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["blank", "openclaw", "hermes"]);
        assert_eq!(
            catalog.iter().filter(|e| e.is_selectable()).map(|e| e.id.as_str()).collect::<Vec<_>>(),
            vec!["blank"]
        );

        let serialized = serde_json::to_value(catalog).unwrap();
        let arr = serialized.as_array().unwrap();
        for item in arr {
            let obj = item.as_object().unwrap();
            assert_eq!(obj.len(), 5);
            assert!(!obj.contains_key("pinned_version") && !obj.contains_key("sha256"));
        }
        assert!(arr[0]["reason"].is_null());
        assert_eq!(arr[1]["state"], "planned");

        assert_eq!(ImageCatalog::helper_bundle("blank", catalog), None);
        assert_eq!(ImageCatalog::helper_bundle("openclaw", catalog), None);

        let custom = [ImageEntry::new(
            "openclaw",
            "OpenClaw",
            "x",
            ImageState::Ready,
            None,
            Some("1.0.0".into()),
            Some("a".repeat(64)),
        )];
        assert_eq!(
            ImageCatalog::helper_bundle("openclaw", &custom).as_deref(),
            Some("openclaw")
        );

        assert_eq!(ImageCatalog::choose(None, catalog).unwrap().id, "blank");
        assert_eq!(ImageCatalog::choose(Some("nope"), catalog), Err(ImageChoiceError::Unknown));
        assert_eq!(
            ImageCatalog::choose(Some("hermes"), catalog),
            Err(ImageChoiceError::NotAvailable {
                reason: "Waiting for a pinned release and checksum".into()
            })
        );
    }
}
