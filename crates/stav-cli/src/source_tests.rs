use super::*;

#[test]
fn an_oversize_source_read_stops_after_the_first_excess_byte() {
    let size = MAX_SOURCE_LEN as u64;
    let mut stream = io::repeat(b' ').take(size * 2);
    let result = read_stream(
        &mut stream,
        Path::new(stav::manifest::FILE_NAME),
        stav::MAX_SOURCE_LEN,
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::FileTooLarge);
    assert_eq!(stream.limit(), size - 1);
}

#[cfg(target_pointer_width = "64")]
#[test]
fn a_size_is_at_most_the_largest_limit_of_a_host() {
    assert_eq!(parse_size("4294967294"), Ok(4_294_967_294));
    assert_eq!(parse_size("100GiB"), Ok(4_294_967_295));
}
