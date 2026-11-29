use wiremock::MockServer;

use super::*;
use crate::{
    testing::{
        http::{Expect, client, collect_spawned, served, session},
        json::{fixture, page},
    },
    types::PageCursor,
};

#[tokio::test]
async fn every_call_carries_the_credential_and_history_pages_hold_at_most_100() {
    let server = MockServer::start().await;
    let client = client(&server);
    let takes = Takes { inner: client.inner(), auth: Some(session()) };
    let preparation = fixture("take_preparation");
    let id: TakeId = preparation["take"]["id"].as_str().unwrap().parse().unwrap();
    let one = Expect::get(format!("/v1/takes/{id}"), preparation).bearer();
    served(&server, one, takes.get(id)).await.unwrap();
    let cancel = Expect::delete(format!("/v1/takes/{id}"), None).bearer();
    served(&server, cancel, takes.cancel(id)).await.unwrap();
    let rows = page(&[fixture("take_history_page/data/0")], None);
    let request = PageRequest::first(500).after(PageCursor::new("t1"));
    let capped = Expect::get("/v1/takes/history", rows.clone())
        .query(&[("after", "t1"), ("limit", "100")])
        .bearer();
    served(&server, capped, takes.history(&request)).await.unwrap();
    let streamed = Expect::get("/v1/takes/history", rows).query(&[("limit", "100")]).bearer();
    served(&server, streamed, collect_spawned(takes.history_stream(300))).await.unwrap();
}
