use super::Numbers;

#[test]
#[cfg(target_pointer_width = "64")]
fn a_number_past_32_bits_keeps_every_number() {
    let limit = u32::MAX as usize;
    let mut list = Numbers::default();
    for number in [7, limit, limit + 1, 8] {
        list.push(number);
    }
    let numbers: Vec<usize> = (0..4).map(|i| list.get(i)).collect();
    assert_eq!(numbers, [7, limit, limit + 1, 8]);
}
