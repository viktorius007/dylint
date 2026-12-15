// run-rustfix

#![allow(dead_code)]

fn main() {
    let xs = vec![[0u8; 16]];
    let mut ys: Vec<[u8; 16]> = Vec::new();
    ys.extend(xs.iter());
    println!("{:?}", xs);
}

fn loop_back_edge(xs: Vec<u8>) {
    let mut ys = Vec::<u8>::new();
    for _ in 0..2 {
        ys.extend(xs.iter());
    }
}

fn borrowed_receiver(xs: &Vec<u8>) {
    let mut ys = Vec::<u8>::new();
    ys.extend((*xs).iter());
}

fn copy_receiver(xs: [u8; 2]) {
    let mut ys = Vec::<u8>::new();
    ys.extend(xs.iter());
    assert_eq!(xs, [0, 1]);
}

fn mutable_receiver(mut xs: Vec<u8>) {
    for_each_mut(xs.iter_mut());
    xs.push(0);
}

fn mutable_reference(xs: &mut Vec<u8>) {
    let mut ys = Vec::<u8>::new();
    ys.extend(xs.iter());
    for_each_mut(xs.iter_mut());
    xs.push(0);
}

fn for_each_mut<'a>(xs: impl IntoIterator<Item = &'a mut u8>) {
    for x in xs {
        *x += 1;
    }
}

trait OwnedOrIter {}

impl OwnedOrIter for Vec<u8> {}
impl OwnedOrIter for std::slice::Iter<'_, u8> {}

fn requires_owned_or_iter(xs: Vec<u8>) {
    fn accept(_: impl OwnedOrIter) {}

    accept(xs.iter());
    assert!(!xs.is_empty());
}
