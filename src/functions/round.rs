use super::{Code, Function, whole};

pub const FUNCTIONS: &[Function] = &[
    Function {
        name: "round",
        about: "Rounds to the nearest whole number.",
        example: "round(2.5)",
        gives: "3",
        code: Code::FloatToInt(|a| whole(a.round())),
    },
    Function {
        name: "round",
        about: "Rounds to a number of decimals.",
        example: "round(3.14159, 2)",
        gives: "3.14",
        code: Code::FloatIntToFloat(|a, digits| {
        let scale = 10f64.powi(digits.clamp(-300, 300) as i32);
        let scaled = a * scale;
        if scaled.is_finite() { scaled.round() / scale } else { a }
    }),
    },
];
