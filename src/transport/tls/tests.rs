use super::*;

#[test]
fn configs_set_alpn_and_leave_the_process_default_alone() {
    let (http, ws) = configs().unwrap();
    assert_eq!(http.alpn_protocols, [b"h2".to_vec(), b"http/1.1".to_vec()]);
    assert_eq!(ws.alpn_protocols, [b"http/1.1".to_vec()]);
    assert!(CryptoProvider::get_default().is_none());
}
