fn discount(amount: i32, percent: i32) -> i32 {
    if amount >= 100 {
        amount - amount * percent / 100
    } else {
        amount
    }
}

fn main() {
    println!("{}", discount(99, 10));
    println!("{}", discount(100, 10));
    println!("{}", discount(250, 20));
}
