fn increment(counter: &mut i32, delta: i32) {
    *counter += delta;
}

fn notify(name: &str, value: i32) {
    println!("{name}={value}");
}

fn main() {
    let mut first = 0;
    let mut second = 10;
    increment(&mut first, 2);
    increment(&mut second, 3);
    notify("first", first);
    notify("second", second);
    notify("first", first);
}
