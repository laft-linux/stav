use super::*;

#[test]
fn an_oversize_source_read_stops_after_the_first_excess_byte() {
    let size = MAX_SOURCE_LEN as u64;
    let mut stream = io::repeat(b' ').take(size * 2);
    let result = read_stream(&mut stream, Path::new(stav::manifest::FILE_NAME));
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::FileTooLarge);
    assert_eq!(stream.limit(), size - 1);
}
