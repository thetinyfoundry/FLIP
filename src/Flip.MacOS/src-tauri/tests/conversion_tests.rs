use flip_lib::core::flip_settings::{ConflictPolicy, FlipRecipe, FlipSettings, OutputDirectoryMode};
use flip_lib::core::output_path_allocator::ConversionBatch;
use flip_lib::core::settings_store::SettingsStore;
use flip_lib::routing::route_planner::RoutePlanner;
use image::{DynamicImage, GenericImageView, ImageBuffer, ImageFormat, Rgba};
use serde_json::Value;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tempfile::tempdir;
use zip::ZipArchive;

#[test]
fn converts_images_formats_without_overwriting_and_flattens_alpha_on_jpeg() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("graphic.png");
    let mut img = ImageBuffer::from_pixel(40, 24, Rgba([0, 0, 0, 0]));
    for y in 4..20 {
        for x in 10..30 {
            img.put_pixel(x, y, Rgba([255, 122, 24, 255]));
        }
    }
    DynamicImage::ImageRgba8(img)
        .save_with_format(&src, ImageFormat::Png)
        .unwrap();

    // Seed pre-existing target file so AutoNumber must never overwrite it
    let pre_existing = dir.path().join("graphic.jpg");
    fs::write(&pre_existing, b"DO_NOT_OVERWRITE").unwrap();

    let planner = RoutePlanner::new();
    let settings = FlipSettings {
        output_mode: OutputDirectoryMode::SameAsSource,
        conflict_policy: ConflictPolicy::AutoNumber,
        ..Default::default()
    };
    let cancel = Arc::new(AtomicBool::new(false));

    for target in ["jpg", "webp", "bmp", "ico", "tiff", "gif"] {
        let res = planner
            .execute_batch(
                std::slice::from_ref(&src),
                target,
                &settings,
                &Value::Null,
                &cancel,
                false,
                |_| {},
            )
            .unwrap();
        assert_eq!(res.succeeded_files, 1, "failed target {target}");
        assert!(PathBuf::from(&res.output_paths[0]).is_file());
    }

    assert_eq!(fs::read(&pre_existing).unwrap(), b"DO_NOT_OVERWRITE");
    let numbered_jpg = dir.path().join("graphic (2).jpg");
    assert!(numbered_jpg.is_file());
    let decoded_jpg = image::open(&numbered_jpg).unwrap();
    assert_eq!(decoded_jpg.dimensions(), (40, 24));
    // Transparent corner flattened onto white for JPEG
    let corner = decoded_jpg.get_pixel(0, 0);
    assert!(corner.0[0] > 240 && corner.0[1] > 240 && corner.0[2] > 240);
}

#[test]
fn converts_data_serialization_spreadsheets_and_archives_roundtrip() {
    let dir = tempdir().unwrap();
    let planner = RoutePlanner::new();
    let settings = FlipSettings::default();
    let cancel = Arc::new(AtomicBool::new(false));

    let json_path = dir.path().join("users.json");
    fs::write(
        &json_path,
        r#"[{"name":"Mario","city":"Roma","score":9.5},{"name":"Ada","city":"Milano","score":10}]"#,
    )
    .unwrap();

    for fmt in ["yaml", "toml", "xml", "csv", "xlsx", "ods", "html", "md"] {
        let res = planner
            .execute_batch(
                std::slice::from_ref(&json_path),
                fmt,
                &settings,
                &Value::Null,
                &cancel,
                false,
                |_| {},
            )
            .unwrap();
        assert_eq!(res.succeeded_files, 1, "json -> {fmt} failed");
        assert!(PathBuf::from(&res.output_paths[0]).metadata().unwrap().len() > 0);
    }

    let tar_src = dir.path().join("bundle.tar");
    {
        let f = File::create(&tar_src).unwrap();
        let mut tb = tar::Builder::new(f);
        let payload = b"hello tar archive";
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tb.append_data(&mut header, "readme.txt", &payload[..]).unwrap();
        tb.finish().unwrap();
    }
    let zip_res = planner
        .execute_batch(&[tar_src], "zip", &settings, &Value::Null, &cancel, false, |_| {})
        .unwrap();
    assert_eq!(zip_res.succeeded_files, 1);
    let mut za = ZipArchive::new(File::open(&zip_res.output_paths[0]).unwrap()).unwrap();
    assert!(za.by_name("readme.txt").is_ok());
}

#[test]
fn converts_markdown_to_docx_epub_fb2_rst_and_3d_meshes_and_geo() {
    let dir = tempdir().unwrap();
    let planner = RoutePlanner::new();
    let settings = FlipSettings::default();
    let cancel = Arc::new(AtomicBool::new(false));

    let md = dir.path().join("guide.md");
    fs::write(&md, "# Titolo Caffè\n\nParagrafo locale FLIP.\n").unwrap();
    for fmt in ["docx", "epub", "fb2", "rst", "html", "rtf"] {
        let res = planner
            .execute_batch(
                std::slice::from_ref(&md),
                fmt,
                &settings,
                &Value::Null,
                &cancel,
                false,
                |_| {},
            )
            .unwrap();
        assert_eq!(res.succeeded_files, 1, "md -> {fmt}");
    }

    let stl = dir.path().join("cube_face.stl");
    fs::write(
        &stl,
        "solid f\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 2 0 0\nvertex 0 2 0\nendloop\nendfacet\nendsolid f\n",
    )
    .unwrap();
    for fmt in ["obj", "ply", "gltf", "glb", "3mf", "png", "dxf", "svg"] {
        let res = planner
            .execute_batch(
                std::slice::from_ref(&stl),
                fmt,
                &settings,
                &Value::Null,
                &cancel,
                false,
                |_| {},
            )
            .unwrap();
        assert_eq!(res.succeeded_files, 1, "stl -> {fmt}");
    }

    let gpx = dir.path().join("route.gpx");
    fs::write(
        &gpx,
        r#"<?xml version="1.0" encoding="UTF-8"?><gpx version="1.1"><trk><name>Run</name><trkseg><trkpt lat="41.9" lon="12.5"><ele>20</ele></trkpt></trkseg></trk></gpx>"#,
    )
    .unwrap();
    for fmt in ["kml", "geojson"] {
        let res = planner
            .execute_batch(
                std::slice::from_ref(&gpx),
                fmt,
                &settings,
                &Value::Null,
                &cancel,
                false,
                |_| {},
            )
            .unwrap();
        assert_eq!(res.succeeded_files, 1, "gpx -> {fmt}");
    }
}

#[test]
fn executes_quick_tools_and_multi_step_recipe() {
    let dir = tempdir().unwrap();
    SettingsStore::use_test_directory(Some(dir.path().join("store")));
    let src = dir.path().join("photo.png");
    DynamicImage::ImageRgba8(ImageBuffer::from_pixel(120, 60, Rgba([255, 122, 24, 255])))
        .save_with_format(&src, ImageFormat::Png)
        .unwrap();

    let planner = RoutePlanner::new();
    let settings = FlipSettings::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let recipe = FlipRecipe {
        id: "r1".into(),
        name: "Crop + WebP".into(),
        description: String::new(),
        steps: vec!["tool:crop".into(), "webp".into()],
        created_utc: "2026-01-01T00:00:00Z".into(),
    };
    let batch = planner
        .execute_recipe(std::slice::from_ref(&src), &recipe, &settings, &cancel, |_| {})
        .unwrap();
    assert_eq!(batch.succeeded_files, 1);
    assert!(batch.output_paths[0].ends_with(".webp"));

    // Explicit test of KeepOnlyIfSmaller via ConversionBatch
    let tiny = dir.path().join("tiny.png");
    fs::write(&tiny, b"small-src").unwrap();
    let smaller_settings = FlipSettings {
        keep_only_if_smaller: true,
        ..Default::default()
    };
    let mut b = ConversionBatch::new(smaller_settings, false);
    let job = b.stage_for_source(&tiny).unwrap();
    let staged = job.staged_path("big.webp");
    fs::write(&staged, vec![7u8; 500]).unwrap();
    let out = b
        .commit_staged(&job, &staged, &tiny, None, "webp", true)
        .unwrap();
    assert_eq!(out.output_path, tiny);
    SettingsStore::use_test_directory(None);
}
