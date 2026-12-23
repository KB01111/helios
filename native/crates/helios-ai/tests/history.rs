use helios_ai::history::HistoryStore;
use std::sync::Barrier;

#[test]
fn separate_stores_append_to_the_same_session_without_losing_messages() {
    let dir = tempfile::tempdir().unwrap();
    let start = Barrier::new(4);
    std::thread::scope(|scope| {
        for i in 0..4 {
            let store = HistoryStore::in_dir(dir.path());
            let start = &start;
            scope.spawn(move || {
                start.wait();
                store.create_or_append("shared", "user", &i.to_string(), i).unwrap();
            });
        }
    });
    let session = HistoryStore::in_dir(dir.path()).get_session("shared").unwrap().unwrap();
    let mut messages: Vec<_> = session.messages.into_iter().map(|message| message.content).collect();
    messages.sort();
    assert_eq!(messages, ["0", "1", "2", "3"]);
}
