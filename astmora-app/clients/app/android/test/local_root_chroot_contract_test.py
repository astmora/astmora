import subprocess
from pathlib import Path


ANDROID_ROOT = Path(__file__).resolve().parents[1]
APP_ROOT = ANDROID_ROOT.parents[2]
CHROOT_DIR = APP_ROOT / "scripts/android-chroot"
MODULE_DIR = CHROOT_DIR / "module"
KT_DIR = ANDROID_ROOT / "app/src/main/kotlin/ai/astmora/workbench"


def test_ksu_module_shell_scripts_pass_posix_syntax_check() -> None:
    posix_scripts = [
        MODULE_DIR / "bin/astmora-ctl",
        MODULE_DIR / "customize.sh",
        MODULE_DIR / "service.sh",
        MODULE_DIR / "uninstall.sh",
    ]
    for script in posix_scripts:
        assert script.is_file(), f"missing {script}"
        content = script.read_text(encoding="utf-8")
        assert content.startswith("#!/system/bin/sh\n"), f"{script.name} must use #!/system/bin/sh"
        res = subprocess.run(["sh", "-n", str(script)], capture_output=True, text=True)
        assert res.returncode == 0, f"sh -n failed for {script}: {res.stderr}"


def test_host_packaging_scripts_pass_syntax_check() -> None:
    bash_scripts = [
        CHROOT_DIR / "build-arm64-server.sh",
        CHROOT_DIR / "build-rootfs.sh",
        CHROOT_DIR / "package-ksu-module.sh",
        CHROOT_DIR / "deploy-adb.sh",
    ]
    for script in bash_scripts:
        assert script.is_file(), f"missing {script}"
        res = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True)
        assert res.returncode == 0, f"bash -n failed for {script}: {res.stderr}"

    patch_py = (CHROOT_DIR / "patch_rootfs_tar.py").read_text(encoding="utf-8")
    assert 'APT::Sandbox::User "root";' in patch_py
    assert "aid_inet" in patch_py
    assert "3003" in patch_py
    assert "usr/local/bin/astmora-server" in patch_py
    assert 'make_symlink_info("sdcard", "/mnt/sdcard")' in patch_py


def test_chroot_scripts_respect_android_kernel_and_safety_invariants() -> None:
    ctl = (MODULE_DIR / "bin/astmora-ctl").read_text(encoding="utf-8")
    uninstall = (MODULE_DIR / "uninstall.sh").read_text(encoding="utf-8")
    service = (MODULE_DIR / "service.sh").read_text(encoding="utf-8")

    assert "/proc/mounts" in ctl
    assert "dev/pts" in ctl
    assert "devpts" in ctl
    assert "sync-dns" in ctl
    assert "bootstrap-tools" in ctl
    assert "/proc/net/tcp" in ctl
    assert '"--json"' in ctl
    assert "do_status()" in ctl
    assert "ensure_sdcard_symlink" in ctl
    assert 'ln -s /mnt/sdcard "$ROOTFS/sdcard"' in ctl

    assert "sys.boot_completed" in service
    assert "mount-sdcard" in service

    assert "stop --umount" in uninstall
    uninstall_code = "\n".join(
        line for line in uninstall.splitlines() if not line.lstrip().startswith("#")
    )
    assert "rm -rf" not in uninstall_code
    assert "rm -r" not in uninstall_code


def test_android_app_integrates_local_root_controller_and_settings_ui() -> None:
    controller = (KT_DIR / "LocalRootServerController.kt").read_text(encoding="utf-8")
    endpoint_cfg = (KT_DIR / "ServerEndpointConfig.kt").read_text(encoding="utf-8")
    settings_ui = (KT_DIR / "WorkbenchSettings.kt").read_text(encoding="utf-8")

    assert "object LocalRootServerController" in controller
    assert "fun parseLocalRootStatusJson(" in controller
    assert "LOCAL_ROOT_DAEMON_ID" in controller
    assert "fun upsertLocalRootEndpoint(" in endpoint_cfg
    assert "fun isLoopbackServerUrl(" in endpoint_cfg
    assert "fun LocalRootServerCard(" in settings_ui
    assert "LocalRootServerCard(" in settings_ui
