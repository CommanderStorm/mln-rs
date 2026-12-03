use approx::assert_abs_diff_eq;

use super::*;

fn rgba(text: &str) -> Option<[f64; 4]> {
    parse(text).map(|([r, g, b], alpha)| [r, g, b, alpha])
}

/// The color of `hsl()` with these hue, saturation, lightness and alpha.
fn hsl(hue: f64, saturation: f64, lightness: f64, alpha: f64) -> [f64; 4] {
    let [r, g, b] = hsl_to_srgb(hue, saturation, lightness);
    [r, g, b, alpha]
}

#[test]
fn named_colors_are_sorted() {
    assert!(NAMED_COLORS.is_sorted_by_key(|&(name, _)| name));
}

/// Straight red, green, blue and alpha, with red, green and blue outside
/// 0..1 for a color outside sRGB.
#[test]
fn parses_each_syntax_to_its_straight_color() {
    let yellowish = [0.593_719, 0.490_828, 0.190_116, 1.0];
    let gray = [0.502_111, 0.502_111, 0.502_111, 1.0];
    let tan = [0.836_748, 0.589_605, 0.363_997, 1.0];
    let cases = [
        // Keywords, in any case.
        ("white", [1.0, 1.0, 1.0, 1.0]),
        ("RED", [1.0, 0.0, 0.0, 1.0]),
        ("AquaMarine", [127.0 / 255.0, 1.0, 212.0 / 255.0, 1.0]),
        ("rebeccapurple", [0.4, 0.2, 0.6, 1.0]),
        ("transparent", [0.0, 0.0, 0.0, 0.0]),
        ("TRANSPARENT", [0.0, 0.0, 0.0, 0.0]),
        // Hex: 3, 4, 6 and 8 digits.
        ("#369", [0.2, 0.4, 0.6, 1.0]),
        ("#fff0", [1.0, 1.0, 1.0, 0.0]),
        ("#FFFC", [1.0, 1.0, 1.0, 0.8]),
        ("#234a", [34.0 / 255.0, 51.0 / 255.0, 68.0 / 255.0, 2.0 / 3.0]),
        ("#b96710", [185.0 / 255.0, 103.0 / 255.0, 16.0 / 255.0, 1.0]),
        ("#FFCc9933", [1.0, 0.8, 0.6, 0.2]),
        ("#4682B466", [70.0 / 255.0, 130.0 / 255.0, 180.0 / 255.0, 0.4]),
        // rgb(): numbers 0..255 or percentages, clamped, and an alpha clamped
        // to 0..1.
        ("rgb(0 51 0)", [0.0, 0.2, 0.0, 1.0]),
        ("rgb(0,0.5,1)", [0.0, 0.5 / 255.0, 1.0 / 255.0, 1.0]),
        ("rgb(127.5 0 0)", [0.5, 0.0, 0.0, 1.0]),
        ("rgb(26,207,26,0.5)", [26.0 / 255.0, 207.0 / 255.0, 26.0 / 255.0, 0.5]),
        ("rgb(0,0,0,.1e-4)", [0.0, 0.0, 0.0, 1e-5]),
        ("rgb(100 200 300)", [100.0 / 255.0, 200.0 / 255.0, 1.0, 1.0]),
        ("rgb(-100 300 153)", [0.0, 1.0, 0.6, 1.0]),
        ("rgb(0% 50% 0%)", [0.0, 0.5, 0.0, 1.0]),
        ("rgb(-10% 200% 60%)", [0.0, 1.0, 0.6, 1.0]),
        ("rgb(128% 51% 255%)", [1.0, 0.51, 1.0, 1.0]),
        ("rgb(0 0 0 / -3.4e-2)", [0.0, 0.0, 0.0, 0.0]),
        ("rgb(0 0 0 / -10%)", [0.0, 0.0, 0.0, 0.0]),
        ("rgb(0% 0% 0% / 1.1)", [0.0, 0.0, 0.0, 1.0]),
        ("rgb(0 0 0 / 110%)", [0.0, 0.0, 0.0, 1.0]),
        // hsl(): the hue wraps, saturation and lightness clamp.
        ("hsl(0 100% 50%)", [1.0, 0.0, 0.0, 1.0]),
        ("hsl(240 100% 25%)", [0.0, 0.0, 0.5, 1.0]),
        ("hsl(120 100% 50% / .25)", [0.0, 1.0, 0.0, 0.25]),
        ("hsl(300,100%,25.1%)", hsl(300.0, 100.0, 25.1, 1.0)),
        ("hsl(240,0%,55%,0.2)", hsl(240.0, 0.0, 55.0, 0.2)),
        ("hsl(700 0% 67.3% / 100%)", hsl(700.0, 0.0, 67.3, 1.0)),
        ("Hsl( -100 -10.5% 67.3% / 100% )", hsl(-100.0, 0.0, 67.3, 1.0)),
        ("hsl(0 0% 0% / -10%)", [0.0, 0.0, 0.0, 0.0]),
        ("hsl(0 0% 0% / 110%)", [0.0, 0.0, 0.0, 1.0]),
        // oklch(), oklab() and color(display-p3 ...), `none` read as 0.
        ("oklch(70% 0.1 30)", [0.836_736, 0.526_627, 0.475_198, 1.0]),
        ("oklch(0.8 0.05 160 / 0.75)", [0.638_114, 0.784_944, 0.701_091, 0.75]),
        ("oklch(0.6 0.1 90)", yellowish),
        ("oklch(0.6 none 90)", gray),
        ("oklch(0.6 0.1 none)", [0.692_324, 0.398_84, 0.492_791, 1.0]),
        ("oklch(0.7 0.3 140)", [-0.240_335, 0.771_585, -0.305_472, 1.0]),
        ("oklch(0.9 0.3 300)", [1.004_286, 0.625_509, 1.515_87, 1.0]),
        ("oklab(70% 0.086603 0.05)", [0.836_736, 0.526_627, 0.475_198, 1.0]),
        ("oklab(0.6 0 0 / 0.75)", [0.502_111, 0.502_111, 0.502_111, 0.75]),
        ("oklab(0.6 0 0.1)", yellowish),
        ("oklab(0.6 none none)", gray),
        ("oklab(0.7 -0.229813 0.192836)", [-0.240_334, 0.771_585, -0.305_471, 1.0]),
        ("color(display-p3 0.917488 0.200287 0.138561)", [1.0, 0.0, 0.0, 1.0]),
        ("color(display-p3 0.5 0.5 0.5 / 0.75)", [0.5, 0.5, 0.5, 0.75]),
        ("color(display-p3 0.8 0.6 0.4)", tan),
        ("color(display-p3 0 1 0)", [-0.511_605, 1.018_266, -0.310_675, 1.0]),
        ("color(display-p3 1.2 -0.1 0.3)", [1.3114, -0.302_01, 0.251_398, 1.0]),
    ];
    for (text, expected) in cases {
        let actual = rgba(text).unwrap_or_else(|| panic!("{text}: no color"));
        assert_abs_diff_eq!(&actual[..], &expected[..], epsilon = 5e-6);
    }
}

/// Each spelling parses to the same color as the first of its row.
#[test]
fn equivalent_spellings_parse_to_the_same_color() {
    let cases: &[(&str, &[&str])] = &[
        (
            "rgb(0 51 0)",
            &[
                "rgb(0, 51, 0)",
                "rgb(0.0, 51.0, +0.0)",
                "rgba(0, 51, 0)",
                "rgba(0, 51, 0, 1)",
                "rgba(0, 51, 0, 100%)",
                "rgba( 0, 51, 0, 100% )",
                "rgba( 00 ,51 ,0 ,100% )",
                " rgb(.0 51 0 / 1)",
                "rgb(0.0 51.0 0.0 / 1.0) ",
                "RGB(0 51 0 / 100%)",
                "rgb(  0  51  0/1  )",
                "rgb(0 5.1e+1 0 / .1e1)",
            ],
        ),
        ("rgb(0,0.5,1)", &["rgb(0 0.5 1)"]),
        ("rgba(0,0,0,0.1)", &["rgb(0 0 0 / .1)", "rgb(0 0 0 / 10%)", "rgb(0% 0% 0% / 10%)"]),
        ("rgb(0 0 0 / 0)", &["rgb(0 0 0 / .0)", "rgb(0 0 0 / -.0)", "rgb(0% 0% 0% / -.2)"]),
        (
            "rgb(0% 50% 0%)",
            &[
                "rgb(0%, 50%, 0%)",
                "rgba(0%, 50%, 0%, 100%)",
                "rgba(-0e1%,5E1%,0%,1)",
                "rgb(.0% 50% 0% / 100%)",
                "rgb( 0% 50% 0% /  100% )",
                "rgb(-1e-9% 50% 0% /1)",
            ],
        ),
        (
            "hsl(300,100%,25.1%)",
            &[
                "hsla(300,100%,25.1%,1)",
                "hsl(300 100% 25.1%)",
                "hsl(300 100% 25.1%/1.0)",
                "hsl(300deg 100% 25.1% / 100%)",
            ],
        ),
        (
            "hsl(240,0%,55%,0.2)",
            &[
                "hsla( 240 ,.0% ,55.0% ,20% )",
                "hsl(240 0% 55% / 20%)",
                "hsl(24e1deg 0e1% 55% / 2e-1)",
                "hsla(240 -1e-7% 55% / 2e1%)",
            ],
        ),
        ("hsl(0 0% 0% / 0)", &["hsl(0,0%,0%,+0)", "hsla(0deg,0%,0%,-0)", " hsla(.0,.0%,.0%,.0%)"]),
        ("hsl(120 100% 25%)", &["hsl(120.0 100.0% 25.0%)", "hsl(120deg 100% 25% / 1)", "hsla(120deg,100%,25%,100%)"]),
        (
            "hsl(120 100% 50% / .25)",
            &[
                "HSLA(120,100%,50%,.25)",
                "hsl(120deg 100% 50% / 25%)",
                "hsl(480 100% 50% / 25%)",
                "hsl(-240deg 100% 50% / 25%)",
            ],
        ),
        ("hsl(0 100% 50%)", &["hsl(0.0 200% 50%)"]),
        ("hsl(0 0% 0%)", &["hsl(-0 -100% -100%)"]),
        (
            "oklch(0.6 0.1 90)",
            &[
                "oklch(60% 25% 90deg)",
                "oklch(0.6 0.1 100grad)",
                "oklch(0.6 0.1 1.5707963267948966rad)",
                "oklch(0.6 0.1 0.25turn)",
                "oklch(0.6 0.1 450)",
                "oklch(0.6 0.1 -270deg)",
                "OKLCH(60% 0.1 90DEG)",
                "oklch(6e-1 1E-1 +9e1)",
                "oklch(+.6 .1 90 / 1)",
                " oklch(  0.6\t0.1\n90  /  100% ) ",
            ],
        ),
        // A huge angle wraps before it converts to degrees.
        ("oklch(0.6 0.1 0)", &["oklch(0.6 0.1 1e306turn)"]),
        ("oklch(1 0.1 30)", &["oklch(1.2 0.1 30)", "oklch(120% 0.1 30)"]),
        ("oklch(0 0.1 30)", &["oklch(-0.1 0.1 30)", "oklch(none 0.1 30)"]),
        ("oklch(0.6 0 30)", &["oklch(0.6 -0.1 30)"]),
        ("oklch(0.6 0.1 30)", &["oklch(0.6 0.1 30 / 1.5)"]),
        ("oklch(0.6 0.1 30 / 0)", &["oklch(0.6 0.1 30 / -1)", "oklch(0.6 0.1 30 / none)"]),
        ("oklch(0.6 0.1 30 / 0.5)", &["oklch(0.6 0.1 30 / 50%)"]),
        (
            "oklab(0.6 0 0.1)",
            &[
                "oklab(60% 0% 25%)",
                "oklab(0.6 none 0.1)",
                "OKLAB(60% 0 0.1)",
                "oklab(6e-1 0 1E-1)",
                "oklab(+.6 -0 .1 / 1)",
                " oklab(  0.6\t0\n0.1  /  100% ) ",
            ],
        ),
        // a and b are signed, 100% of them 0.4.
        ("oklab(0.6 -0.1 0.04)", &["oklab(0.6 -25% 10%)"]),
        ("oklab(1 0.1 0.1)", &["oklab(1.2 0.1 0.1)", "oklab(120% 0.1 0.1)"]),
        ("oklab(0 0.1 0.1)", &["oklab(-0.1 0.1 0.1)", "oklab(none 0.1 0.1)"]),
        ("oklab(0.6 0.1 0.1)", &["oklab(0.6 0.1 0.1 / 1.5)"]),
        ("oklab(0.6 0.1 0.1 / 0)", &["oklab(0.6 0.1 0.1 / -1)", "oklab(0.6 0.1 0.1 / none)"]),
        ("oklab(0.6 0.1 0.1 / 0.5)", &["oklab(0.6 0.1 0.1 / 50%)"]),
        (
            "color(display-p3 0.8 0.6 0.4)",
            &[
                "color(display-p3 80% 60% 40%)",
                "COLOR(DISPLAY-P3 0.8 0.6 0.4)",
                "color(display-p3 8e-1 6E-1 +.4)",
                "color(display-p3 0.8 0.6 0.4 / 1.5)",
                " color(  display-p3\t0.8\n0.6 0.4  /  100% ) ",
            ],
        ),
        ("color(display-p3 0 0.6 0.4)", &["color(display-p3 none 0.6 0.4)"]),
        (
            "color(display-p3 0.8 0.6 0.4 / 0)",
            &["color(display-p3 0.8 0.6 0.4 / -1)", "color(display-p3 0.8 0.6 0.4 / none)"],
        ),
        ("color(display-p3 0.8 0.6 0.4 / 0.5)", &["color(display-p3 0.8 0.6 0.4 / 50%)"]),
        // A huge component makes finite channels, those of 1e6.
        ("color(display-p3 1e6 0 0)", &["color(display-p3 1e200 0 0)"]),
        ("color(display-p3 -1e6 0 0)", &["color(display-p3 -1e200 0 0)"]),
    ];
    for &(canonical, spellings) in cases {
        let expected = rgba(canonical).unwrap_or_else(|| panic!("{canonical}: no color"));
        for &text in spellings {
            let actual = rgba(text).unwrap_or_else(|| panic!("{text}: no color"));
            assert_abs_diff_eq!(&actual[..], &expected[..], epsilon = 1e-9);
        }
    }
    assert!(parse("oklch(0.6 0.1 1e307rad)").is_some());
}

#[test]
fn rejects_malformed_colors() {
    let mut invalid: Vec<String> = [
        // Not a keyword.
        "not a color name",
        "",
        "blak",
        "aqua-marine",
        "aqua marine",
        "__proto__",
        // Hex: only 3, 4, 6 or 8 digits after a `#`, and no sign.
        "#",
        "#ff",
        "#ffg",
        "#fffg",
        "#fffff",
        "#fffffff",
        "#fffffffg",
        "#fffffffff",
        "fff",
        "# fff",
        "#+f00ff",
        "#00+f00",
        // No space before the parenthesis, and one of each.
        "rgb (0,0,0)",
        "rgba (0,0,0,0)",
        "hsl (0,0%,0%)",
        "hsla (0,0%,0%,1)",
        "oklch (0.6 0.1 90)",
        "oklch(0.6 0.1 90",
        "oklch(0.6 0.1 90))",
        "oklab (0.6 0 0.1)",
        "oklab(0.6 0 0.1",
        "color (display-p3 0.8 0.6 0.4)",
        "color(display-p3 0.8 0.6 0.4))",
        // An infinite hue is no angle.
        "hsl(1e999 50% 50%)",
        "hsl(-1e999deg, 50%, 50%)",
    ]
    .map(str::to_owned)
    .to_vec();

    let rgb_arguments = [
        // all numbers or all percentages
        "10%, 50%, 0",
        "255, 50%, 0%",
        "255, 50%, 0%, 1",
        "0 50% 255 / 1",
        "128 51% 255",
        // commas everywhere or nowhere
        "0, 0 0",
        "0, 0, 0 0",
        "0, 0, 0 / 1",
        "0 0 0, 1",
        // no angles or keywords
        "0, 0, 0deg",
        "0, 0, 0, 0deg",
        "0, 0, 0, light",
        // malformed numbers
        "--1,0,0",
        "+-1,0,0",
        "1.1.1,0,0",
        ".-1,0,0",
        "..1,0,0",
        "1e1.1,0,0",
        "1e.1,0,0",
        // 3 or 4 arguments
        "",
        "0",
        ", 0,",
        "0, 0",
        "0, 0,",
        ", 0, 0",
        "0 0 0 /",
        "0, 0, 0, 0, 0",
        "0%, 0%, 0%,",
        "0% 0% 0% /",
        ", 0%, 50%, 100%, 100%",
    ];
    let hsl_arguments = [
        "0,0%,0 %",
        // the hue is a number or an angle; saturation and lightness percentages
        "0%,0%,0%",
        "0 deg,0%,0%",
        "10, 50%, 0",
        "0,0,0",
        "0,0%,0",
        // commas everywhere or nowhere
        "0, 0% 0%",
        "0, 0% 0%, 1",
        "0,0%,light,1",
        "--1,0%,0%",
        "1e.1,0%,0%",
        // 3 or 4 arguments
        "",
        "0 0%",
        "0,0%,0%,1,0%",
        "0 0% 0% /",
        "0,0%,0%,",
    ];
    // oklch() and oklab() take three components and an alpha after a slash,
    // separated by spaces.
    let oklch_arguments = [
        "0.6, 0.1, 90",
        "0.6 0.1 90, 0.5",
        "",
        "0.6 0.1",
        "0.6 0.1 90 0.5",
        "0.6 0.1 90 /",
        "0.6 0.1 90 / 0.5 / 0.5",
        // the hue is a number or an angle, the rest numbers or percentages
        "0.6 0.1 90%",
        "0.6 0.1 90 deg",
        "0.6 0.1 90grads",
        "0.6 0.1 nonedeg",
        "0.6deg 0.1 90",
        "1. 0.1 90",
        "0.6 0.1 --90",
        "0.6 0.1 9e",
        "0.6 0.1 1e999",
    ];
    let oklab_arguments = [
        "0.6, 0, 0.1",
        "0.6 0",
        "0.6 0 0.1 0.5",
        "0.6 0 0.1 / 0.5 / 0.5",
        "0.6 0deg 0.1",
        "0.6 0 0.1turn",
        "1. 0 0.1",
        "0.6 0 1e999",
    ];
    let color_arguments = [
        "display-p3 0.8, 0.6, 0.4",
        "display-p3",
        "display-p3 0.8 0.6",
        "display-p3 0.8 0.6 0.4 0.5",
        "display-p3 0.8 0.6 0.4 /",
        "display-p3 0.8 0.6 0.4 / 0.5 / 0.5",
        // only Display P3
        "0.8 0.6 0.4",
        "srgb 0.8 0.6 0.4",
        "displayp3 0.8 0.6 0.4",
        "display-p3 0.8deg 0.6 0.4",
        "display-p3 1. 0.6 0.4",
        "display-p3 0.8 0.6 1e999",
    ];
    for (functions, arguments) in [
        (&["rgb", "rgba"][..], &rgb_arguments[..]),
        (&["hsl", "hsla"], &hsl_arguments),
        (&["oklch"], &oklch_arguments),
        (&["oklab"], &oklab_arguments),
        (&["color"], &color_arguments),
    ] {
        for function in functions {
            invalid.extend(arguments.iter().map(|arguments| format!("{function}({arguments})")));
        }
    }
    for text in invalid {
        assert!(parse(&text).is_none(), "{text}: {:?}", rgba(&text));
    }
}
