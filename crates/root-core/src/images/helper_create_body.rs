//! Builds the JSON object sent to a helper's `POST /v1/workloads` (`HelperCreateBody.swift`).

use crate::images::{ImageCatalog, ImageEntry};
use crate::machines::CreateWorkloadOperatorRequest;
use serde_json::{json, Map, Value};

/// Builds the sanitized helper workload creation payload from parent-derived values only.
pub struct HelperCreateBody;

impl HelperCreateBody {
    pub fn make(
        command_id: &str,
        request: &CreateWorkloadOperatorRequest,
        machine_default_image: Option<&str>,
        catalog: &[ImageEntry],
    ) -> Map<String, Value> {
        let mut body = Map::new();
        body.insert("command_id".into(), json!(command_id));
        body.insert("name".into(), json!(request.name));
        body.insert("kind".into(), json!(request.kind));
        body.insert("cpu".into(), json!(request.cpu));
        body.insert("ram_mb".into(), json!(request.ram_mb));
        body.insert("disk_gb".into(), json!(request.disk_gb));
        body.insert("gpu_mode".into(), json!(request.gpu_mode));

        if let Some(img) = machine_default_image {
            body.insert("image".into(), json!(img));
        }
        if let Some(gpu_gb) = request.gpu_memory_gb {
            body.insert("gpu_memory_gb".into(), json!(gpu_gb));
        }
        if let Some(sockets) = request.cpu_sockets {
            body.insert("cpu_sockets".into(), json!(sockets));
        }
        if let Some(ref cpu_type) = request.cpu_type {
            body.insert("cpu_type".into(), json!(cpu_type));
        }
        if let Some(ref flags) = request.cpu_flags {
            body.insert("cpu_flags".into(), json!(flags));
        }
        if let Some(limit) = request.cpu_limit_percent {
            body.insert("cpu_limit_percent".into(), json!(limit));
        }
        if let Some(bundle) = ImageCatalog::helper_bundle(&request.bundle, catalog) {
            body.insert("bundle".into(), json!(bundle));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::ImageState;

    #[test]
    fn blank_request_omits_optional_fields_and_image_only_comes_from_machine_default() {
        let req = CreateWorkloadOperatorRequest::parse(
            br#"{"name":"demo","kind":"vm","cpu":2,"ram_mb":2048,"disk_gb":20}"#,
        )
        .unwrap();
        let body = HelperCreateBody::make("rc-1", &req, None, ImageCatalog::entries());
        assert_eq!(body.len(), 7);
        assert!(!body.contains_key("image") && !body.contains_key("bundle"));

        let with_default = HelperCreateBody::make(
            "rc-1",
            &req,
            Some("images:ubuntu/24.04"),
            ImageCatalog::entries(),
        );
        assert_eq!(
            with_default.get("image").and_then(|v| v.as_str()),
            Some("images:ubuntu/24.04")
        );

        let ready_cat = [ImageEntry::new(
            "openclaw",
            "OpenClaw",
            "x",
            ImageState::Ready,
            None,
            Some("1.0.0".into()),
            Some("a".repeat(64)),
        )];
        let oc_req = CreateWorkloadOperatorRequest::parse(
            br#"{"name":"demo","kind":"vm","cpu":2,"ram_mb":2048,"disk_gb":20,"bundle":"openclaw"}"#,
        )
        .unwrap();
        let oc_body = HelperCreateBody::make("rc-1", &oc_req, None, &ready_cat);
        assert_eq!(oc_body.get("bundle").and_then(|v| v.as_str()), Some("openclaw"));
    }
}
