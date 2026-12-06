use net::RequestPacer;
use warframe_market::{MarketHttp, USER_AGENT};
#[test]
fn the_user_agent_names_this_application_and_its_home() {
    assert!(USER_AGENT.starts_with("Voidview/"), "{USER_AGENT}");
    assert!(
        USER_AGENT.contains("github.com/xadips/voidview"),
        "{USER_AGENT}"
    );
}

#[test]
fn a_transport_builds_without_touching_the_network() {
    assert!(MarketHttp::new(RequestPacer::new()).is_ok());
}
