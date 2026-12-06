//! Headless capture of relic reward artwork.

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
use runtime::{Runtime, fake::FakeBackend};
use slint::{ComponentHandle, LogicalSize, Model, PhysicalSize, platform::WindowEvent};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ui::{
    shell::{Shell, ShellOptions},
    view::Page,
};
use warframe_acquisition::RelicRewardIndex;

#[test]
fn fixture_relic_reward_art_is_visible() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let json = serde_json::json!([{
        "uniqueName":"/Lotus/Types/Game/Projections/T2VoidProjectionABronze",
        "name":"Meso D1 Intact", "imageName":"RelicMesoD.png",
        "rewards":[
            {"item":{"name":"Orthos Prime Handle"},"chance":25.33},
            {"item":{"name":"2X Forma Blueprint"},"chance":11},
            {"item":{"name":"Orthos Prime Blade"},"chance":11},
            {"item":{"name":"Dual Kamas Prime Blade"},"chance":2},
            {"item":{"name":"Lex Prime Blueprint"},"chance":25.33},
            {"item":{"name":"2X Forma Blueprint"},"chance":25.33}
        ]
    }]);
    let index = RelicRewardIndex::from_wfcd_json(&serde_json::to_vec(&json).unwrap()).unwrap();
    let backend = Arc::new(
        FakeBackend::new()
            .with_cached_relic_catalog(index, 10)
            .with_clock(10),
    );
    let runtime = Runtime::start(backend.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Relics,
            artwork: false,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.show().unwrap();
    ui.set_density_preference(0);
    ui.invoke_relic_browse_set_owned(0);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        shell.pump();
        if let Some(card) = ui.get_relic_browse_cards().row_data(0)
            && card.rewards.row_count() == 6
        {
            let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                &[42, 100, 200, 255],
                1,
                1,
            );
            let image = slint::Image::from_rgba8(buffer);
            for reward in card.rewards.iter() {
                if let Some(mut artwork) = reward.artwork.row_data(0) {
                    artwork.image = image.clone();
                    artwork.has_image = true;
                    reward.artwork.set_row_data(0, artwork);
                }
            }
            break;
        }
        assert!(Instant::now() < deadline, "relic rewards did not load");
        std::thread::sleep(Duration::from_millis(5));
    }
    let directory = std::env::var_os("VOIDVIEW_AGENT_LOG_DIR").map_or_else(
        || {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/test-output/relic-browser")
        },
        std::path::PathBuf::from,
    );
    std::fs::create_dir_all(&directory).unwrap();
    for (width, height, scale) in [(900, 560, 1.0), (900, 560, 1.6), (1500, 850, 1.0)] {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        ));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(width as f32, height as f32),
        });
        let snapshot = ui.window().take_snapshot().unwrap();
        let file = std::fs::File::create(
            directory.join(format!("relic-browser-meso-d1-{width}-{scale}.png")),
        )
        .unwrap();
        let mut encoder = png::Encoder::new(file, snapshot.width(), snapshot.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(snapshot.as_bytes())
            .unwrap();
    }
    ui.hide().unwrap();
    runtime.shutdown();
}
