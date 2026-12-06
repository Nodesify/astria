// Shapes drawn twice: two `area` methods that only a compiler tells apart.
import { Circle, Square, describe } from "./shapes";

/** Add up one circle and one square. */
export function renderAll(): string {
  const circle = new Circle(2);
  const square = new Square(3);
  const circleArea = circle.area();
  const squareArea = square.area();
  const text = describe(circle);
  return [circleArea, squareArea, text].join(", ");
}
