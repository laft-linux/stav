use super::Ids;

#[test]
fn a_list_keeps_its_order_beyond_what_it_holds_itself() {
    for len in 0..6 {
        let ids: Ids = (0..len).collect();
        assert!(ids.iter().copied().eq(0..len), "{len}");
        let mut kept = ids.clone();
        kept.retain(|id| id % 2 == 0);
        assert!(kept.iter().copied().eq((0..len).step_by(2)), "{len}");
        let mut sorted = ids;
        sorted.sort_by_key(std::cmp::Reverse);
        assert!(sorted.iter().copied().eq((0..len).rev()), "{len}");
    }
}
