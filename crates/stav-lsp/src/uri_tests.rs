use std::path::Path;

use super::{from_path, to_path};

#[test]
fn a_path_round_trips_through_its_uri() {
    let path = Path::new("/home/a b/ünï/main#1?.stav");
    let uri = from_path(path);
    assert_eq!(uri, "file:///home/a%20b/%C3%BCn%C3%AF/main%231%3F.stav");
    assert_eq!(to_path(&uri).as_deref(), Some(path));
}

#[test]
fn only_file_uris_name_a_path() {
    assert_eq!(to_path("untitled:Untitled-1"), None);
    assert_eq!(to_path("file://localhost.example/etc/x.stav"), None);
    for uri in [
        "file://localhost/etc/x.stav",
        "FiLe://LOCALHOST/etc/x.stav",
        "file:/etc/x.stav",
    ] {
        assert_eq!(to_path(uri).as_deref(), Some(Path::new("/etc/x.stav")));
    }
}
