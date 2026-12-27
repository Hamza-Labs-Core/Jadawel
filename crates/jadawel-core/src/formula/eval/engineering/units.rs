// SPDX-License-Identifier: MPL-2.0
use super::{Answer, CellError::Na};

// Each family uses its first symbol as the reference unit. Factors and
// prefix eligibility were checked against Excel 16 on Windows.
fn unit(symbol: &str) -> Option<(&'static str, f64, bool)> {
    Some(match symbol {
        "g" => ("g", 1.0, true),
        "sg" => ("g", 14593.902937206363, false),
        "lbm" => ("g", 453.59237, false),
        "u" => ("g", 1.660538782e-24, true),
        "ozm" => ("g", 28.349523125, false),
        "grain" => ("g", 0.06479891, false),
        "cwt" | "shweight" => ("g", 45359.237, false),
        "uk_cwt" | "lcwt" | "hweight" => ("g", 50802.34544, false),
        "stone" => ("g", 6350.29318, false),
        "ton" => ("g", 907184.74, false),
        "uk_ton" | "LTON" | "brton" => ("g", 1016046.9088, false),
        "m" => ("m", 1.0, true),
        "mi" => ("m", 1609.344, false),
        "Nmi" => ("m", 1852.0, false),
        "in" => ("m", 0.0254, false),
        "ft" => ("m", 0.3048, false),
        "yd" => ("m", 0.9144, false),
        "ang" => ("m", 1e-10, true),
        "ell" => ("m", 1.143, false),
        "ly" => ("m", 9460730472580800.0, true),
        "parsec" | "pc" => ("m", 3.0856775812815532e+16, true),
        "Picapt" | "Pica" => ("m", 0.0003527777777777778, false),
        "pica" => ("m", 0.004233333333333334, false),
        "survey_mi" => ("m", 1609.3472186944373, false),
        "yr" => ("yr", 1.0, false),
        "day" | "d" => ("yr", 0.0027378507871321013, false),
        "hr" => ("yr", 0.00011407711613050422, false),
        "mn" | "min" => ("yr", 1.901285268841737e-06, false),
        "sec" | "s" => ("yr", 3.168808781402895e-08, true),
        "Pa" | "p" => ("Pa", 1.0, true),
        "atm" | "at" => ("Pa", 101325.0, true),
        "mmHg" => ("Pa", 133.322, true),
        "Torr" => ("Pa", 133.32236842105263, false),
        "psi" => ("Pa", 6894.757293168362, false),
        "N" => ("N", 1.0, true),
        "dyn" | "dy" => ("N", 1e-05, true),
        "lbf" => ("N", 4.4482216152605005, false),
        "pond" => ("N", 0.00980665, true),
        "J" => ("J", 1.0, true),
        "e" => ("J", 1e-07, true),
        "c" => ("J", 4.184, true),
        "cal" => ("J", 4.1868, true),
        "eV" | "ev" => ("J", 1.602176487e-19, true),
        "HPh" | "hh" => ("J", 2684519.537696173, false),
        "Wh" | "wh" => ("J", 3600.0, true),
        "flb" => ("J", 1.3558179483314003, false),
        "BTU" | "btu" => ("J", 1055.05585262, false),
        "W" | "w" => ("W", 1.0, true),
        "HP" | "h" => ("W", 745.6998715822702, false),
        "PS" => ("W", 735.49875, false),
        "T" => ("T", 1.0, true),
        "ga" => ("T", 0.0001, true),
        "l" | "L" | "lt" => ("l", 1.0, true),
        "tsp" => ("l", 0.00492892159375, false),
        "tspm" => ("l", 0.005, false),
        "tbs" => ("l", 0.01478676478125, false),
        "oz" => ("l", 0.0295735295625, false),
        "cup" => ("l", 0.2365882365, false),
        "pt" | "us_pt" => ("l", 0.473176473, false),
        "uk_pt" => ("l", 0.56826125, true),
        "qt" => ("l", 0.946352946, false),
        "gal" => ("l", 3.785411784, false),
        "uk_qt" => ("l", 1.1365225, false),
        "uk_gal" => ("l", 4.54609, false),
        "ang3" => ("l", 1e-27, true),
        "ft3" => ("l", 28.316846592, false),
        "in3" => ("l", 0.016387064, false),
        "ly3" => ("l", 8.467866646237152e+50, false),
        "m3" => ("l", 1000.0, true),
        "mi3" => ("l", 4168181825440.5796, false),
        "yd3" => ("l", 764.554857984, false),
        "Nmi3" => ("l", 6352182208000.0, false),
        "Picapt3" | "Pica3" => ("l", 4.39039566186557e-08, false),
        "barrel" => ("l", 158.987294928, false),
        "bushel" => ("l", 35.23907016688, false),
        "GRT" | "regton" => ("l", 2831.6846592, false),
        "MTON" => ("l", 1132.67386368, false),
        "m2" => ("m2", 1.0, true),
        "ar" => ("m2", 100.0, true),
        "ang2" => ("m2", 1e-20, true),
        "ft2" => ("m2", 0.09290304, false),
        "in2" => ("m2", 0.00064516, false),
        "ly2" => ("m2", 8.95054210748189e+31, false),
        "mi2" => ("m2", 2589988.110336, false),
        "Nmi2" => ("m2", 3429904.0, false),
        "Picapt2" | "Pica2" => ("m2", 1.2445216049382715e-07, false),
        "yd2" => ("m2", 0.83612736, false),
        "Morgen" => ("m2", 2500.0, false),
        "uk_acre" => ("m2", 4046.8564224, false),
        "us_acre" => ("m2", 4046.8726098742522, false),
        "ha" => ("m2", 10000.0, false),
        "bit" => ("bit", 1.0, true),
        "byte" => ("bit", 8.0, true),
        "m/s" | "m/sec" => ("m/s", 1.0, true),
        "m/h" | "m/hr" => ("m/s", 0.0002777777777777778, true),
        "mph" => ("m/s", 0.44704, true),
        "kn" => ("m/s", 0.5144444444444445, false),
        "admkn" => ("m/s", 0.5147733333333333, false),
        "K" | "kel" => ("K", 1.0, true),
        "Rank" => ("K", 0.5555555555555556, false),
        _ => return None,
    })
}

fn resolve(symbol: &str) -> Answer<(&'static str, f64, f64)> {
    let normalized = symbol.replace("^2", "2").replace("^3", "3");
    let s = normalized.as_str();
    match s {
        "C" | "cel" => return Ok(("K", 1., 273.15)),
        "F" | "fah" => return Ok(("K", 5. / 9., 273.15 - 32. * 5. / 9.)),
        "Reau" => return Ok(("K", 1.25, 273.15)),
        _ => {}
    }
    if let Some((family, factor, _)) = unit(s) {
        return Ok((family, factor, 0.));
    }
    let prefixes = [
        ("da", 1e1),
        ("ki", 1024.),
        ("Mi", 2_f64.powi(20)),
        ("Gi", 2_f64.powi(30)),
        ("Ti", 2_f64.powi(40)),
        ("Pi", 2_f64.powi(50)),
        ("Ei", 2_f64.powi(60)),
        ("Zi", 2_f64.powi(70)),
        ("Yi", 2_f64.powi(80)),
        ("Y", 1e24),
        ("Z", 1e21),
        ("E", 1e18),
        ("P", 1e15),
        ("T", 1e12),
        ("G", 1e9),
        ("M", 1e6),
        ("k", 1e3),
        ("h", 1e2),
        ("e", 10.),
        ("d", 1e-1),
        ("c", 1e-2),
        ("m", 1e-3),
        ("u", 1e-6),
        ("n", 1e-9),
        ("p", 1e-12),
        ("f", 1e-15),
        ("a", 1e-18),
        ("z", 1e-21),
        ("y", 1e-24),
    ];
    for (prefix, multiplier) in prefixes {
        let Some(rest) = s.strip_prefix(prefix) else {
            continue;
        };
        if let Some((family, factor, true)) = unit(rest) {
            if prefix.ends_with('i') && family != "bit" {
                return Err(Na);
            }
            let power = if rest.ends_with('2') {
                2
            } else if rest.ends_with('3') {
                3
            } else {
                1
            };
            return Ok((family, factor * multiplier.powi(power), 0.));
        }
    }
    Err(Na)
}

pub(super) fn convert(x: f64, from: &str, to: &str) -> Answer<f64> {
    let (a, source, offset) = resolve(from)?;
    let (b, target, origin) = resolve(to)?;
    if a != b {
        return Err(Na);
    }
    if offset == origin {
        return Ok(x * (source / target));
    }
    Ok((x * source + offset - origin) / target)
}
