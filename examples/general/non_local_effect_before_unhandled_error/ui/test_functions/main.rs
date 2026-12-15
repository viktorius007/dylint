#[inline(never)]
fn modify_then_fail(flag: &mut bool) -> Result<(), ()> {
    *flag = true;
    Err(())
}

#[test]
fn verifies_failure() {
    let mut flag = false;
    let _ = modify_then_fail(&mut flag);
    assert!(flag);
}
