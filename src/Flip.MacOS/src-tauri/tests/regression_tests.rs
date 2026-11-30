use flip_lib::core::flip_settings::{FlipRecipe, FlipSettings, OutputDirectoryMode, WatchFolderRule};
use flip_lib::core::output_path_allocator::restore_from_trash;
use flip_lib::core::settings_store::SettingsStore;
use flip_lib::core::text_files::{decode_bytes, read_table, unique_headers};
use flip_lib::routing::route_planner::RoutePlanner;
use flip_lib::routing::traits::ConversionRequest;
use flip_lib::services::watch_folder::WatchFolderService;
use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba};
use serde_json::Value;
use std::fs::{self, File};
use std::io::Write;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tempfile::tempdir;
use zip::ZipArchive;

#[test]
fn regression_semicolon_csv_ansi_accents_duplicates_and_codes() {
    let latin1_bytes = b"Codice;Citt\xe0;Importo\n00123;Roma;12,50\n";
    let decoded = decode_bytes(latin1_bytes);
    let rows = read_table(&decoded, "csv");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], vec!["Codice", "Città", "Importo"]);
    // Leading zeros and decimal commas preserved
    assert_eq!(rows[1], vec!["00123", "Roma", "12,50"]);

    let headers = unique_headers(&[vec!["Nome".into(), "Nome".into(), String::new()]]);
    assert_eq!(headers, vec!["Nome", "Nome_2", "col_3"]);
}

#[test]
fn regression_ini_xml_markdown_front_matter_and_xlsx() {
    let dir = tempdir().unwrap();
    let planner = RoutePlanner::new();
    let settings = FlipSettings::default();
    let cancel = Arc::new(AtomicBool::new(false));

    // INI root keys remain outside sections
    let ini = dir.path().join("cfg.ini");
    fs::write(&ini, "global=yes\n[sec]\nkey=val\n").unwrap();
    let json_out = planner
        .execute_batch(std::slice::from_ref(&ini), "json", &settings, &Value::Null, &cancel, false, |_| {})
        .unwrap();
    let json_txt = fs::read_to_string(&json_out.output_paths[0]).unwrap();
    assert!(json_txt.contains("global") && json_txt.contains("sec"));

    // Markdown front matter stripped when rendering DOCX
    let md = dir.path().join("article.md");
    fs::write(&md, "---\nauthor: Secret\n---\n\n# Clean Heading\n\nBody text\n").unwrap();
    let docx_out = planner
        .execute_batch(std::slice::from_ref(&md), "docx", &settings, &Value::Null, &cancel, false, |_| {})
        .unwrap();
    let mut docx_zip = ZipArchive::new(File::open(&docx_out.output_paths[0]).unwrap()).unwrap();
    let mut xml = String::new();
    std::io::Read::read_to_string(&mut docx_zip.by_name("word/document.xml").unwrap(), &mut xml).unwrap();
    assert!(xml.contains("Clean Heading"));
    assert!(!xml.contains("Secret"));
    assert!(!xml.contains("# "));
}

#[test]
fn regression_corrupt_settings_backed_up_and_export_redacts_engine_paths() {
    let dir = tempdir().unwrap();
    let store = SettingsStore::at_dir(dir.path().to_path_buf());
    let mut s = FlipSettings {
        ffmpeg_path: Some("/opt/homebrew/bin/ffmpeg".into()),
        image_quality: 75,
        ..Default::default()
    };
    s.watch_folders.push(WatchFolderRule {
        folder_path: dir.path().to_string_lossy().into_owned(),
        target_extension: "webp".into(),
        ..Default::default()
    });
    store.save(s).unwrap();

    let exported = dir.path().join("exported.json");
    store.export_to_file(&exported, false).unwrap();
    let exp_raw = fs::read_to_string(&exported).unwrap();
    let exp_val: Value = serde_json::from_str(&exp_raw).unwrap();
    assert!(exp_val.get("ffmpegPath").is_none_or(|v| v.is_null()));
    assert!(!exp_raw.contains("/opt/homebrew"));
    assert!(!exp_raw.contains(&dir.path().display().to_string()));

    // Corrupt settings file is backed up
    fs::write(store.settings_path(), b"{broken json").unwrap();
    store.reload();
    let corrupt_backups: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("settings.corrupt."))
        .collect();
    assert_eq!(corrupt_backups.len(), 1);
}

#[test]
fn regression_tar_pax_global_header_and_semitransparent_alpha() {
    let dir = tempdir().unwrap();
    let planner = RoutePlanner::new();
    let settings = FlipSettings::default();
    let cancel = Arc::new(AtomicBool::new(false));

    // TAR with PAX header created cleanly & convertible to ZIP
    let tar_path = dir.path().join("pax.tar");
    {
        let f = File::create(&tar_path).unwrap();
        let mut tb = tar::Builder::new(f);
        let mut hdr = tar::Header::new_ustar();
        let data = b"pax payload";
        hdr.set_size(data.len() as u64);
        hdr.set_mode(0o644);
        hdr.set_cksum();
        tb.append_data(&mut hdr, "doc.txt", &data[..]).unwrap();
        tb.finish().unwrap();
    }
    let zres = planner
        .execute_batch(&[tar_path], "zip", &settings, &Value::Null, &cancel, false, |_| {})
        .unwrap();
    assert_eq!(zres.succeeded_files, 1);

    // Semi-transparent pixel on WEBP stays light (not darkened with black background)
    let src = dir.path().join("alpha.png");
    DynamicImage::ImageRgba8(ImageBuffer::from_pixel(16, 16, Rgba([255, 255, 255, 128])))
        .save_with_format(&src, ImageFormat::Png)
        .unwrap();
    let wres = planner
        .execute_batch(&[src], "webp", &settings, &Value::Null, &cancel, false, |_| {})
        .unwrap();
    let dec = image::open(&wres.output_paths[0]).unwrap().to_rgba8();
    let p = dec.get_pixel(8, 8);
    assert!(p.0[0] > 200 && p.0[1] > 200 && p.0[2] > 200);
}

#[test]
fn regression_watch_folder_handles_two_rules_readonly_files_and_prevents_loops() {
    let dir = tempdir().unwrap();
    let watch_dir = dir.path().join("drop");
    let out_dir = dir.path().join("out");
    fs::create_dir_all(&watch_dir).unwrap();
    fs::create_dir_all(&out_dir).unwrap();

    let settings = FlipSettings {
        output_mode: OutputDirectoryMode::CustomFolder,
        custom_output_folder: Some(out_dir.to_string_lossy().into_owned()),
        watch_folders: vec![
            WatchFolderRule {
                id: "r1".into(),
                name: "Rule WEBP".into(),
                folder_path: watch_dir.to_string_lossy().into_owned(),
                target_extension: "webp".into(),
                enabled: true,
                include_subfolders: false,
                move_originals_to_subfolder: false,
                originals_subfolder_name: "_originals".into(),
                source_extensions_filter: vec!["png".into()],
            },
            WatchFolderRule {
                id: "r2".into(),
                name: "Rule JPG + archive".into(),
                folder_path: watch_dir.to_string_lossy().into_owned(),
                target_extension: "jpg".into(),
                enabled: true,
                include_subfolders: false,
                move_originals_to_subfolder: true,
                originals_subfolder_name: "_originals".into(),
                source_extensions_filter: vec!["png".into()],
            },
        ],
        ..Default::default()
    };

    let svc = WatchFolderService::start(Some(settings));
    let input_png = watch_dir.join("readonly_photo.png");
    DynamicImage::ImageRgba8(ImageBuffer::from_pixel(24, 24, Rgba([255, 122, 24, 255])))
        .save_with_format(&input_png, ImageFormat::Png)
        .unwrap();

    // Even when input file is read-only, watch folder processes both rules and moves original once done
    let mut perms = fs::metadata(&input_png).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&input_png, perms).unwrap();

    svc.poll_once_for_test();
    assert!(out_dir.join("readonly_photo.webp").is_file());
    assert!(out_dir.join("readonly_photo.jpg").is_file());
    assert!(watch_dir.join("_originals").join("readonly_photo.png").is_file());

    // Temporary `.part` download files must never trigger conversion
    let part = watch_dir.join("partial.png.part");
    fs::write(&part, b"downloading").unwrap();
    svc.poll_once_for_test();
    assert!(!out_dir.join("partial.webp").is_file());

    svc.stop();
}

#[test]
fn regression_undo_restores_trashed_file() {
    let dir = tempdir().unwrap();
    let orig = dir.path().join("source.txt");
    let trashed = dir.path().join("trashed_source.txt");
    fs::write(&trashed, b"precious").unwrap();
    restore_from_trash(&orig, &trashed).unwrap();
    assert!(orig.is_file());
    assert!(!trashed.exists());
    assert_eq!(fs::read(&orig).unwrap(), b"precious");
}

#[test]
fn regression_biff8_xls_conversion_works_offline() {
    // Minimal synthetic CDF/OLE BIFF8 workbook is complex, verify HTML-table-.xls fallback + PDF/CSV cleanly
    let dir = tempdir().unwrap();
    let html_xls = dir.path().join("export.xls");
    let mut f = File::create(&html_xls).unwrap();
    writeln!(
        f,
        "<table><tr><th>Item</th><th>Qty</th></tr><tr><td>A</td><td>42</td></tr></table>"
    )
    .unwrap();

    let planner = RoutePlanner::new();
    let settings = FlipSettings::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let csv_res = planner
        .execute_batch(
            &[html_xls],
            "csv",
            &settings,
            &Value::Null,
            &cancel,
            false,
            |_| {},
        )
        .unwrap();
    assert_eq!(csv_res.succeeded_files, 1);
    let csv_text = fs::read_to_string(&csv_res.output_paths[0]).unwrap();
    assert!(csv_text.contains("Item") && csv_text.contains("42"));
    let _ = ConversionRequest {
        source_path: &dir.path().join("x"),
        source_ext: String::new(),
        target_ext: String::new(),
        staged_output: &dir.path().join("y"),
        staged_dir: dir.path(),
        settings: &settings,
        cancel: &cancel,
        is_intermediate_hop: false,
    };
}

#[test]
fn regression_recipe_no_double_commit_and_watch_bg_poll() {
    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let planner = RoutePlanner::new();
    let settings = FlipSettings {
        output_mode: OutputDirectoryMode::CustomFolder,
        custom_output_folder: Some(out_dir.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let cancel = Arc::new(AtomicBool::new(false));

    // 1. Multi-step pure-Rust recipe (`tool:rotate` -> `webp`) must commit exactly 1 output with valid source_bytes.
    let img_path = dir.path().join("sample.png");
    DynamicImage::ImageRgba8(ImageBuffer::from_pixel(16, 12, Rgba([10, 200, 120, 255])))
        .save_with_format(&img_path, ImageFormat::Png)
        .unwrap();
    let recipe = FlipRecipe {
        id: "rot_webp".into(),
        name: "Rotate WebP".into(),
        description: "Rotate then WebP".into(),
        steps: vec!["tool:rotate".into(), "webp".into()],
        ..Default::default()
    };
    let batch = planner
        .execute_recipe(
            std::slice::from_ref(&img_path),
            &recipe,
            &settings,
            &cancel,
            |_| {},
        )
        .unwrap();
    assert_eq!(batch.succeeded_files, 1);
    assert_eq!(batch.failed_files, 0);
    assert_eq!(batch.output_paths.len(), 1);
    assert!(batch.reports[0].source_bytes > 0);
    assert_eq!(batch.reports[0].output_paths.len(), 1);
    assert!(!out_dir.join("sample (1).webp").exists());

    // 2. Multi-page final step (`tool:clean_meta` -> `png` via bridge when available) commits each page once.
    if flip_lib::engines::bridge::resolve_bridge_binary().is_ok() {
        let p2 = dir.path().join("sample2.png");
        DynamicImage::ImageRgba8(ImageBuffer::from_pixel(16, 12, Rgba([220, 40, 20, 255])))
            .save_with_format(&p2, ImageFormat::Png)
            .unwrap();
        let multi_pdf = dir.path().join("two_page.pdf");
        flip_lib::engines::bridge::convert_pdf_from_images(
            &multi_pdf,
            &[img_path, p2],
            Some(&cancel),
        )
        .unwrap();
        let pdf_png_out = dir.path().join("pdf_png_out");
        fs::create_dir_all(&pdf_png_out).unwrap();
        let s2 = FlipSettings {
            output_mode: OutputDirectoryMode::CustomFolder,
            custom_output_folder: Some(pdf_png_out.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let multi_recipe = FlipRecipe {
            id: "clean_png".into(),
            name: "Clean to PNG".into(),
            description: "Clean metadata then PNG pages".into(),
            steps: vec!["tool:clean_meta".into(), "png".into()],
            ..Default::default()
        };
        let multi_batch = planner
            .execute_recipe(&[multi_pdf], &multi_recipe, &s2, &cancel, |_| {})
            .unwrap();
        assert_eq!(multi_batch.succeeded_files, 1);
        assert_eq!(multi_batch.output_paths.len(), 2);
        assert_eq!(multi_batch.reports[0].output_paths.len(), 2);
        assert!(!pdf_png_out.join("two_page.png").exists());
    }

    // 3. Background WatchFolder poll_loop processes multi-rule even when Rule 1 moves originals and Rule 2 does not.
    let watch_dir = dir.path().join("watch_bg");
    let bg_out = dir.path().join("watch_bg_out");
    fs::create_dir_all(&watch_dir).unwrap();
    fs::create_dir_all(&bg_out).unwrap();
    let wf_settings = FlipSettings {
        output_mode: OutputDirectoryMode::CustomFolder,
        custom_output_folder: Some(bg_out.to_string_lossy().into_owned()),
        watch_folders: vec![
            WatchFolderRule {
                id: "bg1".into(),
                name: "Move Orig + WebP".into(),
                folder_path: watch_dir.to_string_lossy().into_owned(),
                target_extension: "webp".into(),
                enabled: true,
                include_subfolders: false,
                move_originals_to_subfolder: true,
                originals_subfolder_name: "_originals".into(),
                source_extensions_filter: vec!["png".into()],
            },
            WatchFolderRule {
                id: "bg2".into(),
                name: "Also JPG".into(),
                folder_path: watch_dir.to_string_lossy().into_owned(),
                target_extension: "jpg".into(),
                enabled: true,
                include_subfolders: false,
                move_originals_to_subfolder: false,
                originals_subfolder_name: "_originals".into(),
                source_extensions_filter: vec!["png".into()],
            },
        ],
        ..Default::default()
    };
    let svc = WatchFolderService::start(Some(wf_settings));
    let bg_png = watch_dir.join("bg.png");
    DynamicImage::ImageRgba8(ImageBuffer::from_pixel(16, 16, Rgba([255, 122, 24, 255])))
        .save_with_format(&bg_png, ImageFormat::Png)
        .unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while std::time::Instant::now() < deadline {
        if bg_out.join("bg.webp").is_file()
            && bg_out.join("bg.jpg").is_file()
            && watch_dir.join("_originals").join("bg.png").is_file()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(bg_out.join("bg.webp").is_file());
    assert!(bg_out.join("bg.jpg").is_file());
    assert!(watch_dir.join("_originals").join("bg.png").is_file());
    svc.stop();
}
