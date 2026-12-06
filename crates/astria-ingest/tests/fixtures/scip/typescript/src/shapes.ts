// An interface with two classes whose methods share their names.
export interface Shape {
  area(): number;
  name(): string;
}

export class Circle implements Shape {
  constructor(public radius: number) {}

  area(): number {
    return Math.PI * this.radius * this.radius;
  }

  name(): string {
    return "circle";
  }
}

export class Square implements Shape {
  constructor(public side: number) {}

  area(): number {
    return this.side * this.side;
  }

  name(): string {
    return "square";
  }
}

/** Name a shape together with its area. */
export function describe(shape: Shape): string {
  return `${shape.name()} with area ${shape.area()}`;
}
