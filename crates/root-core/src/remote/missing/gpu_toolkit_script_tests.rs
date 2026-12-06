use crate::remote::missing::install_missing_scripts::InstallMissingScripts;
use crate::remote::missing::missing_part::MissingPart;

#[test]
fn the_script_is_nvidias_official_steps_in_order() {
    let script = InstallMissingScripts::script(MissingPart::GpuToolkit, "build", "/home/build/metaservice-box");
    let steps = [
        "https://nvidia.github.io/libnvidia-container/gpgkey",
        "gpg --dearmor",
        "/usr/share/keyrings/nvidia-container-toolkit-keyring.gpg",
        "https://nvidia.github.io/libnvidia-container/stable/deb/nvidia-container-toolkit.list",
        "signed-by=",
        "/etc/apt/sources.list.d/nvidia-container-toolkit.list",
        "aptget update",
        "aptget install nvidia-container-toolkit",
        "ms-done",
    ];
    let mut from = 0;
    for step in steps {
        let found = script[from..].find(step);
        assert!(found.is_some(), "{step}");
        from += found.unwrap_or(0) + step.len();
    }
    assert!(!script.contains("incus admin"), "nothing about Incus is touched");
}
