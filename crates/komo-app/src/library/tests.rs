use super::*;
use crate::test_support::FakeLlm;
use crate::test_support::harness::{Gw, Home};

async fn open() -> (Home, Gw, SessionId) {
    let home = Home::new();
    let gw = home.start(FakeLlm::new(vec![])).await;
    let session = gw.open_session().await;
    (home, gw, session)
}

fn stored_files(home: &Home) -> usize {
    let Ok(bots) = std::fs::read_dir(dir(home.path())) else {
        return 0;
    };
    bots.flatten()
        .filter_map(|bot| std::fs::read_dir(bot.path()).ok())
        .flatten()
        .count()
}

#[tokio::test]
async fn a_delivered_file_is_a_copy_and_changes_become_versions() {
    let (home, gw, session) = open().await;
    let library = gw.state().library();
    let path = real(&home.workspace()).join("周报.md");
    std::fs::write(&path, "第一版").unwrap();
    let source = || Source::File(path.clone());

    let (first, outcome) = library
        .deliver(&session, source(), None, None)
        .await
        .unwrap();
    assert_eq!(outcome, DeliveryOutcome::Added);
    assert_eq!(first.title, "周报.md");
    let (_, outcome) = library
        .deliver(&session, source(), None, None)
        .await
        .unwrap();
    assert_eq!(outcome, DeliveryOutcome::Unchanged);
    assert_eq!(stored_files(&home), 1, "没变的那份不留");

    std::fs::write(&path, "第二版").unwrap();
    let (_, copy) = library.file(&first.id).await.unwrap();
    assert_eq!(std::fs::read_to_string(copy).unwrap(), "第一版");
    let title = Some("  七月\n周报 ".to_owned());
    let (second, outcome) = library
        .deliver(&session, source(), title, None)
        .await
        .unwrap();
    assert_eq!(outcome, DeliveryOutcome::Updated);
    assert_eq!((second.id.as_str(), second.version), (first.id.as_str(), 2));
    assert_eq!(second.title, "七月 周报");
    assert_eq!(stored_files(&home), 2, "旧版还在");

    std::fs::remove_file(&path).unwrap();
    let (_, copy) = library.file(&first.id).await.unwrap();
    assert_eq!(std::fs::read_to_string(copy).unwrap(), "第二版");
    gw.stop().await;
}

#[tokio::test]
async fn directories_missing_files_and_odd_links_are_refused() {
    let (home, gw, session) = open().await;
    let library = gw.state().library();
    let workspace = real(&home.workspace());
    for source in [
        Source::File(workspace.clone()),
        Source::File(workspace.join("没有.md")),
        Source::Link("javascript:alert(1)".into()),
        Source::Link("example.com".into()),
    ] {
        let refused = library.deliver(&session, source.clone(), None, None).await;
        assert_eq!(
            refused.unwrap_err().code(),
            ErrorCode::InvalidRequest,
            "{source:?}"
        );
    }
    assert_eq!(stored_files(&home), 0);
    assert!(library.list(None).await.unwrap().items.is_empty());
    gw.stop().await;
}

fn real(path: &Path) -> PathBuf {
    std::fs::create_dir_all(path).unwrap();
    std::fs::canonicalize(path).unwrap()
}
