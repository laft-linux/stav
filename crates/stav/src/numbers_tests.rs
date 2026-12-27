use super::Numbers;

#[test]
#[cfg(target_pointer_width = "64")]
fn a_number_past_32_bits_keeps_every_number() {
    let limit = u32::MAX as usize;
    let mut pushed = Numbers::with_capacity(0);
    let mut set = Numbers::zeros(4);
    for (index, number) in [7, limit, limit + 1, 8].into_iter().enumerate() {
        pushed.push(number);
        set.set(index, number);
    }
    let mut extended = Numbers::default();
    extended.extend([7, limit, limit + 1, 8]);
    for list in [pushed, set, extended] {
        let numbers: Vec<usize> = (0..list.len()).map(|i| list.get(i)).collect();
        assert_eq!(numbers, [7, limit, limit + 1, 8]);
    }
}
