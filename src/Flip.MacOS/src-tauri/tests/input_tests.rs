use flip_lib::cli::{parse_cli_args, CliCommand};
use flip_lib::core::flip_settings::{FlipSettings, OutputDirectoryMode};
use flip_lib::core::format_registry::FormatRegistry;
use flip_lib::core::policy::{
    safe_archive_entry_path, sanitize_markup_for_offline_render, validate_container,
    validate_input_files, PolicyError, MAX_BATCH_FILES,
};
use flip_lib::core::quick_actions::{parse_flip_url, FLIP_BUNDLE_ID};
use flip_lib::core::settings_store::SettingsStore;
use flip_lib::core::updater;
use flip_lib::core::wheel_shortcut::{
    clamp_wheel_placement, DragTriggerShortcut, IdleShortcut, ScreenRect, ShortcutOrderGate,
    ShortcutPressGate,
};
use flip_lib::routing::route_planner::RoutePlanner;
use flip_lib::services::{browser_drop, clipboard_flip};
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use tempfile::tempdir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[test]
fn shortcut_gates_and_screen_clamp_match_upstream_invariants() {
    let down = DragTriggerShortcut::parse(Some("DOWN")).unwrap();
    assert_eq!(down.id, "DOWN");
    assert_eq!(DragTriggerShortcut::parse(Some("<>")).unwrap().id, "OEM102");
    assert!(DragTriggerShortcut::parse(Some("Ctrl+Shift+A")).is_err());

    let idle = IdleShortcut::parse("⌥+F").unwrap();
    assert!(idle.option);
    assert_eq!(idle.key, "F");
    assert!(IdleShortcut::parse("A").is_err());

    let mut press = ShortcutPressGate::default();
    assert_eq!(press.process(true, true), (true, true));
    assert_eq!(press.process(true, true), (true, false));
    assert_eq!(press.process(false, false), (true, false));
    assert_eq!(press.process(true, false), (false, false));

    let mut order_no_key = ShortcutOrderGate::default();
    order_no_key.mouse_down(100, 100);
    assert!(!order_no_key.mouse_move(120, 120)); // drag without trigger key held never opens

    let mut order = ShortcutOrderGate::default();
    assert!(!order.key_down(false)); // trigger key held before mouse button pressed
    order.mouse_down(100, 100);
    assert!(!order.mouse_move(103, 104)); // < 8px hysteresis
    assert!(order.mouse_move(112, 100)); // >= 8px opens drag window
    order.mouse_up();
    order.key_up();

    let screen = ScreenRect {
        x: 0,
        y: 25,
        width: 1440,
        height: 875,
    };
    let placed = clamp_wheel_placement(10, 30, 600, screen);
    assert_eq!(placed.x, 0);
    assert_eq!(placed.y, 25);
    assert_eq!(placed.size, 600);
}

#[test]
fn input_policy_enforces_batch_caps_symlinks_icloud_and_containers() {
    let empty: Vec<PathBuf> = Vec::new();
    assert_eq!(validate_input_files(&empty), Err(PolicyError::InvalidBatchCount));

    let dir = tempdir().unwrap();
    let mut files = Vec::new();
    for i in 0..MAX_BATCH_FILES {
        let p = dir.path().join(format!("item_{i}.txt"));
        fs::write(&p, b"content").unwrap();
        files.push(p);
    }
    assert_eq!(validate_input_files(&files).unwrap().len(), MAX_BATCH_FILES);

    let extra = dir.path().join("extra.txt");
    fs::write(&extra, b"overflow").unwrap();
    files.push(extra);
    assert_eq!(validate_input_files(&files), Err(PolicyError::InvalidBatchCount));

    let target = dir.path().join("real.png");
    fs::write(&target, b"png").unwrap();
    let symlink = dir.path().join("sym.png");
    std::os::unix::fs::symlink(&target, &symlink).unwrap();
    assert!(matches!(
        validate_input_files(&[symlink]),
        Err(PolicyError::SymlinkRefused(_))
    ));

    let icloud = dir.path().join(".report.pdf.icloud");
    fs::write(&icloud, b"stub").unwrap();
    assert!(matches!(
        validate_input_files(&[icloud]),
        Err(PolicyError::CloudFileNotDownloaded(_))
    ));

    // Container bomb (> 256 MiB expanded)
    let bomb = dir.path().join("bomb.zip");
    {
        let f = File::create(&bomb).unwrap();
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zw.start_file("payload.txt", opts).unwrap();
        let buf = vec![0u8; 1024 * 1024];
        for _ in 0..257 {
            zw.write_all(&buf).unwrap();
        }
        zw.finish().unwrap();
    }
    assert_eq!(validate_container(&bomb), Err(PolicyError::ContainerBombDetected));

    assert!(safe_archive_entry_path(dir.path(), "../escape.txt").is_err());
    assert!(safe_archive_entry_path(dir.path(), "/etc/passwd").is_err());
    assert!(safe_archive_entry_path(dir.path(), "ok/file.txt").is_ok());

    let svg = r#"<!DOCTYPE svg [<!ENTITY x SYSTEM "file:///etc/passwd">]><svg onclick="evil()"><script>bad()</script><image href="file:///etc/shadow"/></svg>"#;
    let safe_svg = sanitize_markup_for_offline_render(svg);
    assert!(!safe_svg.contains("<!DOCTYPE"));
    assert!(!safe_svg.contains("<script"));
    assert!(!safe_svg.contains("file:///etc/shadow"));
}

#[test]
fn browser_drop_and_clipboard_enforce_ssrf_and_staging_safety() {
    assert!(browser_drop::validate_and_resolve_public_url("http://127.0.0.1/test.png").is_err());
    assert!(browser_drop::validate_and_resolve_public_url("http://169.254.169.254/latest").is_err());
    assert!(browser_drop::validate_and_resolve_public_url("http://localhost:8080/a.jpg").is_err());
    assert!(browser_drop::validate_and_resolve_public_url("http://[::1]/a.png").is_err());
    assert!(browser_drop::validate_and_resolve_public_url("file:///etc/passwd").is_err());

    let html = r#"<html><body><img src="data:image/png;base64,iVBORw0KGgo=" alt="clip"></body></html>"#;
    let cand = browser_drop::inspect_browser_payload(html, "", "").expect("data URI extracted");
    assert!(cand.is_data_uri);
    assert_eq!(cand.guessed_extension, "png");

    let dir = tempdir().unwrap();
    let tsv = clipboard_flip::classify_and_write_clipboard_text(
        "Col1\tCol2\nA\t1\nB\t2\n",
        dir.path(),
    )
    .unwrap();
    assert!(tsv.file_paths[0].ends_with(".tsv"));

    let mut base = FlipSettings {
        output_mode: OutputDirectoryMode::SameAsSource,
        replace_original: true,
        ..Default::default()
    };
    let eff = clipboard_flip::effective_output_settings(&base, true);
    assert_ne!(eff.output_mode, OutputDirectoryMode::SameAsSource);
    assert!(!eff.replace_original);
    base.output_mode = OutputDirectoryMode::SameAsSource;
    let eff_real = clipboard_flip::effective_output_settings(&base, false);
    assert_eq!(eff_real.output_mode, OutputDirectoryMode::SameAsSource);
    assert!(!eff_real.replace_original);
}

#[test]
fn url_and_cli_reject_removed_create_new_mode() {
    assert!(parse_flip_url("flip://new?kind=txt").is_err());
    assert!(parse_cli_args(["flip", "new", "docx"]).is_err());
    assert_eq!(
        parse_cli_args(["flip", "convert", "a.png", "--to", "webp"]).unwrap(),
        CliCommand::Convert {
            files: vec![PathBuf::from("a.png")],
            formats: vec!["webp".into()],
            report: None,
            evidence_dir: None,
        }
    );
    assert!(FormatRegistry::count() >= 280);
    assert_eq!(FLIP_BUNDLE_ID, "com.thetinyfoundry.flip");
    let mut def = FlipSettings::default();
    assert_eq!(def.gaze_dwell_ms, 1100);
    def.gaze_dwell_ms = 100;
    def.clamp_and_normalize();
    assert_eq!(def.gaze_dwell_ms, 600);
    assert!(updater::validate_support_url(Some("https://www.buymeacoffee.com/1berimHY9M")).is_ok());
    assert!(updater::validate_support_url(Some("https://evil.example.com")).is_err());

    let planner = RoutePlanner::new();
    let settings = FlipSettings::default();
    assert!(planner.find_route("mp3", "stl", &settings).is_none());
    let tmp = tempdir().unwrap();
    SettingsStore::use_test_directory(Some(tmp.path().to_path_buf()));
    assert!(SettingsStore::current().save(FlipSettings::default()).is_ok());
    SettingsStore::use_test_directory(None);
}

#[test]
fn inspect_paths_validates_container_headers_and_runs_fast() {
    let dir = tempdir().unwrap();
    let valid_zip = dir.path().join("sample.zip");
    {
        let f = File::create(&valid_zip).unwrap();
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zw.start_file("doc.txt", opts).unwrap();
        zw.write_all(b"flip zip payload").unwrap();
        zw.finish().unwrap();
    }

    let planner = RoutePlanner::new();
    let settings = FlipSettings::default();
    let res = flip_lib::host::inspect_paths_with_settings(
        &planner,
        &[valid_zip.to_string_lossy().into_owned()],
        &settings,
    );
    assert_eq!(res.files.len(), 1);
    assert_eq!(res.primary_source_ext, "zip");
    assert!(res.diagnostic_message.is_empty());

    let corrupt_zip = dir.path().join("corrupt.zip");
    fs::write(&corrupt_zip, b"corrupt bytes").unwrap();
    let bad_res = flip_lib::host::inspect_paths_with_settings(
        &planner,
        &[corrupt_zip.to_string_lossy().into_owned()],
        &settings,
    );
    assert!(bad_res.compatible_formats.is_empty());
    assert!(!bad_res.diagnostic_message.is_empty());
}
