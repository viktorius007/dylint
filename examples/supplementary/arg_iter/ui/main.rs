// run-rustfix
// rustfix-only-machine-applicable

fn good<I: IntoIterator<Item = u32>>(iter: I) {
    for item in iter {
        println!("{item}");
    }
}

fn bad<I: Iterator<Item = u32>>(iter: I) {
    for item in iter {
        println!("{item}");
    }
}

fn bad_with_type_parameter<T: std::fmt::Debug, I: Iterator<Item = T>>(iter: I) {
    for item in iter {
        println!("{item:?}");
    }
}

fn with_other_bound<I: Iterator<Item = u32> + Clone>(iter: I) {
    let cloned = iter.clone();
    for item in iter.chain(cloned) {
        println!("{item}");
    }
}

fn main() {
    let v = [1, 2, 3];

    good(v);

    bad(v.iter().copied());
    bad_with_type_parameter(v.iter());
    with_other_bound(v.into_iter());
}
