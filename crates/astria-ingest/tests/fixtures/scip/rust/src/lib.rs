//! Shapes drawn twice: two `area` methods that only a compiler tells apart.
pub mod shapes;

use shapes::Shape;

/// Add up one circle and one square.
pub fn render_all() {
    let circle = shapes::Circle { radius: 2.0 };
    let square = shapes::Square { side: 3.0 };
    circle.area();
    square.area();
    shapes::describe(&circle);
    let total: f64 = [circle.area(), square.area()]
        .into_iter()
        .sum();
    println!("{total}");
}
