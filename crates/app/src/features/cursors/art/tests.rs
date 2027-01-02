use super::*;

#[test]
fn idle_child_keeps_its_number_and_tint_after_sixteen_overlays_fade() {
    use super::super::{Cursors, badge::Badge, child_index};

    let mut cursors = Cursors::default();
    let start = |c: &mut Cursors, agent: &str| {
        c.active.insert(agent.to_owned(), Default::default());
        let index = child_index(c, agent).unwrap();
        let frame = RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 255, 255]));
        let tinted = Badge::new(index, "").apply(frame);
        let center = tinted.width() / 2;
        (index, tinted[(center, center)])
    };
    let mut previous = Vec::new();
    for i in 0..16 {
        let agent = format!("child-{i}");
        previous.push(start(&mut cursors, &agent));
        cursors.active.remove(&agent);
    }
    let newcomer = start(&mut cursors, "child-16");
    let returning = start(&mut cursors, "child-0");
    assert_eq!(returning, previous[0]);
    assert_eq!(newcomer.0, 16);
    assert!(previous.iter().all(|(_, tint)| *tint != newcomer.1));
}

#[test]
fn child_badges_distinguish_simultaneous_petals_and_keep_the_hotspot() {
    let sprite = Sprite::load(Path::new(""), "petal").unwrap();
    let base = sprite.frame(&Settings::default(), Action::Idle, 0.);
    let first = super::super::badge::Badge::new(0, "Agent 1").apply(base.clone());
    let second = super::super::badge::Badge::new(1, "Agent 2").apply(base.clone());
    assert_ne!(first, second);
    for f in [first, second] {
        let c = f.width() / 2;
        assert!(f[(c, c)][3] > 0);
        assert!(f.rows().take((c - 12) as usize).flatten().any(|p| p[3] > 0));
        assert_ne!(f[(c + 14, c + 14)], base[(54 + 14, 54 + 14)]);
    }
}

#[test]
fn petal_anchors_actions_and_fades_without_moving_the_tip() {
    let sprite = Sprite::load(Path::new(""), "petal").unwrap();
    let mut settings = Settings::default();
    let idle = sprite.frame(&settings, Action::Idle, 0.25);
    let center = idle.width() / 2;
    assert!(idle[(center, center)][3] > 0);
    for action in [Action::Click, Action::Typing, Action::Scroll, Action::Move] {
        let frame = sprite.frame(&settings, action, 0.25);
        assert_ne!(frame, idle);
        assert!(frame[(center, center)][3] > 0);
    }
    assert_ne!(idle, sprite.frame(&settings, Action::Idle, 0.5));
    settings.trail = false;
    assert_ne!(idle, sprite.frame(&settings, Action::Idle, 0.25));
    assert!(
        sprite
            .frame(&settings, Action::Click, 1.6)
            .pixels()
            .all(|p| p[3] == 0)
    );
}

#[test]
fn library_uses_local_assets_only() {
    let scratch = crate::TestDir::new();
    let dir = scratch.0.clone();
    let save = |file: &str| {
        std::fs::write(
            dir.join("test.json"),
            serde_json::json!({"title":"Test","file":file}).to_string(),
        )
        .unwrap()
    };
    save("test.svg");
    std::fs::write(dir.join("test.svg"), r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="blue"/></svg>"#).unwrap();
    assert!(list(&dir).contains(&("test".into(), "Test".into())));
    let frame = Sprite::load(&dir, "test")
        .unwrap()
        .frame(&Settings::default(), Action::Idle, 0.);
    assert!(
        frame
            .pixels()
            .any(|p| p[2] == 255 && p[0] == 0 && p[3] == 255)
    );
    assert!(Sprite::load(&dir, "../test").is_err());
    for name in ["../test.svg", "https://example.org/a.png", r"C:\test.svg"] {
        save(name);
        assert!(Sprite::load(&dir, "test").is_err());
    }
    let library = dir.join("library");
    assert!(import_file(&dir.join("test.json"), &library).is_err());
    assert!(!library.exists());
    save("test.svg");
    let source = dir.join("test.json");
    assert_eq!(import_file(&source, &library).unwrap(), "test");
    assert!(Sprite::load(&library, "test").is_ok());
    let original = std::fs::read(library.join("test.json")).unwrap();
    assert!(import_file(&dir.join("test.svg"), &library).is_err());
    assert_eq!(std::fs::read(library.join("test.json")).unwrap(), original);
}

#[test]
fn png_import_preserves_artwork_and_the_selected_dimensions() {
    let source = crate::TestDir::new();
    let dest = crate::TestDir::new();
    let path = source.0.join("mint.png");
    RgbaImage::from_pixel(8, 8, image::Rgba([0, 255, 0, 255]))
        .save(&path)
        .unwrap();
    let id = import_file(&path, &dest.0).unwrap();
    let sprite = Sprite::load(&dest.0, &id).unwrap();
    let settings = Settings {
        size: 60,
        opacity: 0.5,
        ..Default::default()
    };
    let frame = sprite.frame(&settings, Action::Idle, 0.);
    assert_eq!(frame.dimensions(), (180, 180));
    assert_eq!(frame[(110, 110)].0, [0, 255, 0, 128]);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn guide_shader_draws_a_transparent_pulse() {
    let root = crate::TestDir::new();
    let code = GUIDE
        .split_once("```wgsl\n")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    fs::write(root.0.join("pulse.wgsl"), code).unwrap();
    fs::write(
        root.0.join("pulse.json"),
        r#"{"file":"pulse.wgsl","hotspot":[0.5,0.5]}"#,
    )
    .unwrap();
    let sprite = Sprite::load(&root.0, "pulse").unwrap();
    let settings = Settings {
        trail: false,
        ..Default::default()
    };
    let frame = sprite.frame(&settings, Action::Idle, 0.25);
    assert_eq!(frame[(0, 0)][3], 0);
    assert!(frame[(60, 54)][0] > 200 && frame[(60, 54)][3] > 200);
    assert_eq!(frame[(69, 54)][3], 0);
}
