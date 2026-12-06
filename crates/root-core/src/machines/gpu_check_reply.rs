//! Sanitized helper response to "is the GPU visible inside this container" (`GpuCheckReply`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

const C0_END: u32 = 32;
const DEL_CHAR: u32 = 127;
const C1_START: u32 = 0x80;
const C1_END: u32 = 0x9F;

/// Validated GPU visibility reply returned to the operator panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuCheckReply {
    #[serde(alias = "gpuVisible")]
    pub gpu_visible: bool,
    pub how: String,
    pub detail: String,
    pub note: String,
}

impl GpuCheckReply {
    pub const HOWS: [&'static str; 3] = ["nvidia-smi", "device nodes", "none"];
    pub const LONGEST_DETAIL: usize = 1500;
    pub const LONGEST_NOTE: usize = 300;
    pub const NOT_GIVEN_NOTE: &'static str = "No GPU was given to this one.";

    pub fn not_given() -> Self {
        Self {
            gpu_visible: false,
            how: "none".to_string(),
            detail: String::new(),
            note: Self::NOT_GIVEN_NOTE.to_string(),
        }
    }

    pub fn can_have_gpu(kind: &str, gpu_mode: &str) -> bool {
        kind == "container" && gpu_mode == "container"
    }

    pub fn parse(json: Option<&Value>) -> Option<Self> {
        let obj = json?.as_object()?;
        if obj.len() != 4 {
            return None;
        }
        let gpu_visible = obj.get("gpu_visible")?.as_bool()?;
        let how = obj.get("how")?.as_str()?;
        if !Self::HOWS.contains(&how) {
            return None;
        }
        let detail = obj.get("detail")?.as_str()?;
        let note = obj.get("note")?.as_str()?;
        let plain_note = Self::printable(note, Self::LONGEST_NOTE);
        if plain_note.is_empty() {
            return None;
        }
        Some(Self {
            gpu_visible,
            how: how.to_string(),
            detail: Self::printable(detail, Self::LONGEST_DETAIL),
            note: plain_note,
        })
    }

    pub fn printable(text: &str, limit: usize) -> String {
        let kept: String = text
            .chars()
            .filter(|&c| {
                let v = c as u32;
                c == '\n' || (v >= C0_END && v != DEL_CHAR && !(C1_START..=C1_END).contains(&v))
            })
            .collect();
        kept.trim().chars().take(limit).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_good() -> Value {
        json!({
            "gpu_visible": true,
            "how": "nvidia-smi",
            "detail": "NVIDIA GeForce RTX 5090, 580.178.04, 32607 MiB",
            "note": "The GPU is visible inside, and nvidia-smi can talk to it."
        })
    }

    #[test]
    fn helper_answer_is_read() {
        let reply = GpuCheckReply::parse(Some(&sample_good())).expect("valid");
        assert_eq!(
            reply,
            GpuCheckReply {
                gpu_visible: true,
                how: "nvidia-smi".into(),
                detail: "NVIDIA GeForce RTX 5090, 580.178.04, 32607 MiB".into(),
                note: "The GPU is visible inside, and nvidia-smi can talk to it.".into(),
            }
        );

        let mut nodes = sample_good();
        nodes["how"] = json!("device nodes");
        nodes["detail"] = json!("");
        assert_eq!(GpuCheckReply::parse(Some(&nodes)).unwrap().how, "device nodes");

        let mut none_mode = sample_good();
        none_mode["gpu_visible"] = json!(false);
        none_mode["how"] = json!("none");
        assert!(!GpuCheckReply::parse(Some(&none_mode)).unwrap().gpu_visible);
    }

    #[test]
    fn non_contract_shapes_are_refused() {
        assert_eq!(GpuCheckReply::parse(None), None);
        for patch in [
            json!({"how": "magic"}),
            json!({"gpu_visible": "yes"}),
            json!({"note": ""}),
            json!({"note": 5}),
            json!({"extra": 1}),
        ] {
            let mut merged = sample_good();
            for (k, v) in patch.as_object().unwrap() {
                merged[k] = v.clone();
            }
            assert_eq!(GpuCheckReply::parse(Some(&merged)), None, "{merged}");
        }
        let mut missing = sample_good();
        missing.as_object_mut().unwrap().remove("detail");
        assert_eq!(GpuCheckReply::parse(Some(&missing)), None);
    }

    #[test]
    fn hostile_text_is_cut_to_short_printable_text() {
        let mut hostile = sample_good();
        hostile["detail"] = json!(format!("<script>x</script>\x1b[31m\x07ok\n{}", "y".repeat(5000)));
        hostile["note"] = json!(format!("{}\x00", "n".repeat(900)));
        let reply = GpuCheckReply::parse(Some(&hostile)).expect("parsed");
        assert_eq!(reply.detail.chars().count(), GpuCheckReply::LONGEST_DETAIL);
        assert_eq!(reply.note.chars().count(), GpuCheckReply::LONGEST_NOTE);
        assert!(!reply.detail.contains('\x1b'));
        assert!(!reply.detail.contains('\x07'));
        assert!(reply.detail.starts_with("<script>x</script>[31mok\n"));
    }

    #[test]
    fn only_container_with_gpu_mode_can_have_gpu_inside() {
        assert!(GpuCheckReply::can_have_gpu("container", "container"));
        assert!(!GpuCheckReply::can_have_gpu("container", "none"));
        assert!(!GpuCheckReply::can_have_gpu("vm", "container"));
        assert!(!GpuCheckReply::can_have_gpu("vm", "passthrough"));
        assert_eq!(GpuCheckReply::not_given().note, "No GPU was given to this one.");
        assert!(!GpuCheckReply::not_given().gpu_visible);
    }
}
