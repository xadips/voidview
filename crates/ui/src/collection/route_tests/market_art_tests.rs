use super::*;
use crate::SellingCard;
use slint::{ModelRc, VecModel};

#[test]
fn market_prefetch_tickets_survive_a_full_artwork_tick() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime, ShellOptions::default()).unwrap();
    let work = Rc::new(FakeWork::default());
    shell.set_test_loader(Box::new(Held(work.clone())));
    let ui = shell.window();
    ui.show().unwrap();
    settle(&shell);
    ui.set_selling_rows(ModelRc::new(VecModel::from(
        (0..48)
            .map(|n| SellingCard {
                id: n.to_string().into(),
                portrait_url: format!("https://art.test/{n}.png").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    ui.set_selling_viewport_start(0);
    ui.set_selling_viewport_size(8);
    ui.set_page(Page::Market.index() as i32);
    ui.set_market_show_orders(false);
    for _ in 0..3 {
        ui.invoke_artwork_ready();
    }
    let live = |n: usize| {
        let url = format!("https://art.test/{n}.png");
        work.requests
            .borrow()
            .iter()
            .any(|(name, live, _)| *name == url && live.get())
    };
    assert!(live(0) && live(7));
    assert!(
        live(8),
        "the first row past the viewport was not prefetched"
    );
    // Orders never prefetch inventory art.
    ui.set_market_show_orders(true);
    ui.invoke_artwork_ready();
    assert!(!live(8));
}
