use serde_json::json;

use super::*;
use crate::{MakerCredential, QuoteIdentity, Quoter, model::Order, types::PreparationId};

#[test]
fn flow_requests_are_shared_and_flow_futures_send() {
    fn send<T: Send>(_: T) {}
    fn shared<T: Send + Sync + 'static>() {}
    #[expect(dead_code, reason = "compile-time check only")]
    fn futures(
        session: &Session,
        quoter: &Quoter,
        requests: (&TakeRequest, &TransferRequest, &WithdrawalRequest, &CapitalRequest),
        lines: &QuoteLinesRequest,
        order: &Order,
        preparation: PreparationId,
    ) {
        let (take, transfer, withdrawal, capital) = requests;
        let venue = VenueId::Hyperliquid;
        send(session.take(take));
        send(session.transfer(transfer));
        send(session.withdraw(withdrawal));
        send(session.link_account(&venue));
        send(session.set_up_venue(&venue, None));
        send(session.authorize_wallet(&venue));
        let maker = session.maker(Address::ZERO);
        send(
            maker.add_capital(capital, &QuoteIdentity::new(order.quote_identity_id, Address::ZERO)),
        );
        send(maker.wait_for_funding(order, Duration::ZERO));
        send(maker.wait_for_order(order.id, &[], Duration::ZERO));
        send(maker.close_orders(&[]));
        send(maker.preparation(preparation));
        send(maker.cancel_preparation(preparation));
        send(quoter.lease(Duration::from_secs(30)));
        send(quoter.lines());
        send(quoter.publish_lines(lines));
        send(quoter.cancel_all());
    }
    shared::<TakeRequest>();
    shared::<TransferRequest>();
    shared::<WithdrawalRequest>();
    shared::<CapitalRequest>();
    shared::<QuoteLinesRequest>();
    shared::<Quoter>();
    shared::<MakerCredential>();
}

#[test]
fn request_digests_ignore_key_order_and_attestations() {
    let item = json!({"kind": "pay_take", "typed_data": {"b": 1, "a": [true, null, "x"]}});
    let reordered: Value =
        serde_json::from_str(r#"{"typed_data":{"a":[true,null,"x"],"b":1},"kind":"pay_take"}"#)
            .unwrap();
    let mut attested = reordered.clone();
    attested["attestation"] = json!({"signature": "0x11"});
    let digests = request_digests(std::slice::from_ref(&item));
    assert_eq!(digests, request_digests(&[reordered]));
    assert_eq!(digests, request_digests(&[attested]));
    let mut moved = item;
    moved["typed_data"]["b"] = json!(2);
    assert_ne!(digests, request_digests(&[moved]));
    let mut bytes = Vec::new();
    canonical(&json!({"b": 1, "a": [true, null, "x"]}), &mut bytes);
    assert_eq!(String::from_utf8(bytes).unwrap(), r#"{"a":[true,null,"x"],"b":1}"#);
}
