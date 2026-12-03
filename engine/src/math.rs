use std::ops::{Add, AddAssign, Mul, Neg, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub const fn v3(x: f32, y: f32, z: f32) -> V3 {
    V3 { x, y, z }
}

impl V3 {
    pub const ZERO: V3 = v3(0.0, 0.0, 0.0);
    pub fn dot(self, o: V3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: V3) -> V3 {
        v3(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    pub fn len(self) -> f32 {
        self.dot(self).sqrt()
    }
    pub fn dist(self, o: V3) -> f32 {
        (self - o).len()
    }
    /// Unit vector, or `fallback` if this one is too short to have a direction.
    pub fn unit_or(self, fallback: V3) -> V3 {
        let l = self.len();
        if l > 1e-6 { self * (1.0 / l) } else { fallback }
    }
    pub fn any_perp(self) -> V3 {
        let a = if self.x.abs() < 0.8 { v3(1.0, 0.0, 0.0) } else { v3(0.0, 1.0, 0.0) };
        self.cross(a).unit_or(v3(0.0, 1.0, 0.0))
    }
}
impl Add for V3 {
    type Output = V3;
    fn add(self, o: V3) -> V3 {
        v3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl AddAssign for V3 {
    fn add_assign(&mut self, o: V3) {
        *self = *self + o;
    }
}
impl Sub for V3 {
    type Output = V3;
    fn sub(self, o: V3) -> V3 {
        v3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for V3 {
    type Output = V3;
    fn mul(self, s: f32) -> V3 {
        v3(self.x * s, self.y * s, self.z * s)
    }
}
impl Neg for V3 {
    type Output = V3;
    fn neg(self) -> V3 {
        self * -1.0
    }
}

/// 3x3 matrix stored as rows.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct M3(pub [V3; 3]);

impl M3 {
    pub const ID: M3 = M3([v3(1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0), v3(0.0, 0.0, 1.0)]);
    pub fn apply(&self, v: V3) -> V3 {
        v3(self.0[0].dot(v), self.0[1].dot(v), self.0[2].dot(v))
    }
    pub fn mul(&self, o: &M3) -> M3 {
        let t = o.transpose();
        M3(self.0.map(|r| v3(r.dot(t.0[0]), r.dot(t.0[1]), r.dot(t.0[2]))))
    }
    pub fn transpose(&self) -> M3 {
        let [a, b, c] = self.0;
        M3([v3(a.x, b.x, c.x), v3(a.y, b.y, c.y), v3(a.z, b.z, c.z)])
    }
    pub fn rot_x(a: f32) -> M3 {
        let (s, c) = a.sin_cos();
        M3([v3(1.0, 0.0, 0.0), v3(0.0, c, -s), v3(0.0, s, c)])
    }
    pub fn rot_y(a: f32) -> M3 {
        let (s, c) = a.sin_cos();
        M3([v3(c, 0.0, s), v3(0.0, 1.0, 0.0), v3(-s, 0.0, c)])
    }
    pub fn rot_z(a: f32) -> M3 {
        let (s, c) = a.sin_cos();
        M3([v3(c, -s, 0.0), v3(s, c, 0.0), v3(0.0, 0.0, 1.0)])
    }
    /// Orientation from lean, tilt and turn, in radians.
    pub fn from_turn(roll: f32, pitch: f32, yaw: f32) -> M3 {
        M3::rot_z(roll).mul(&M3::rot_x(pitch)).mul(&M3::rot_y(yaw))
    }
    /// The (roll, pitch, yaw) that `from_turn` would need to give this.
    pub fn to_turn(&self) -> (f32, f32, f32) {
        let [a, b, c] = self.0;
        let flat = c.x.hypot(c.z);
        let pitch = c.y.atan2(flat);
        if flat < 1e-3 {
            // Straight up or down: lean and turn are the same motion.
            return (b.x.atan2(a.x), pitch, 0.0);
        }
        ((-a.y).atan2(b.y), pitch, (-c.x).atan2(c.z))
    }
    /// Remove rounding errors that build up over many small turns.
    pub fn squared_up(&self) -> M3 {
        let x = self.0[0].unit_or(v3(1.0, 0.0, 0.0));
        let z = x.cross(self.0[1]).unit_or(x.any_perp());
        M3([x, z.cross(x), z])
    }
}

/// Rotation plus shift; used for biological assemblies.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Xform {
    pub r: M3,
    pub t: V3,
}
impl Xform {
    pub const ID: Xform = Xform { r: M3::ID, t: V3::ZERO };
    pub fn apply(&self, v: V3) -> V3 {
        self.r.apply(v) + self.t
    }
    pub fn after(&self, o: &Xform) -> Xform {
        Xform { r: self.r.mul(&o.r), t: self.apply(o.t) }
    }
}

/// Principal axes (longest spread first) and their variances. Jacobi method.
pub fn principal_axes(pts: &[V3]) -> ([V3; 3], [f32; 3]) {
    let n = pts.len().max(1) as f64;
    let mut c = [0f64; 3];
    for p in pts {
        c[0] += p.x as f64;
        c[1] += p.y as f64;
        c[2] += p.z as f64;
    }
    c.iter_mut().for_each(|v| *v /= n);
    let mut a = [[0f64; 3]; 3];
    for p in pts {
        let d = [p.x as f64 - c[0], p.y as f64 - c[1], p.z as f64 - c[2]];
        for i in 0..3 {
            for j in 0..3 {
                a[i][j] += d[i] * d[j] / n;
            }
        }
    }
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0f64]];
    for _ in 0..40 {
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            if a[p][q].abs() < 1e-9 {
                continue;
            }
            let th = 0.5 * (2.0 * a[p][q]).atan2(a[q][q] - a[p][p]);
            let (s, c) = th.sin_cos();
            for k in 0..3 {
                let (x, y) = (a[k][p], a[k][q]);
                a[k][p] = c * x - s * y;
                a[k][q] = s * x + c * y;
            }
            for k in 0..3 {
                let (x, y) = (a[p][k], a[q][k]);
                a[p][k] = c * x - s * y;
                a[q][k] = s * x + c * y;
            }
            for k in 0..3 {
                let (x, y) = (v[k][p], v[k][q]);
                v[k][p] = c * x - s * y;
                v[k][q] = s * x + c * y;
            }
        }
    }
    let mut order = [0, 1, 2];
    order.sort_by(|&i, &j| a[j][j].total_cmp(&a[i][i]));
    (
        order.map(|i| v3(v[0][i] as f32, v[1][i] as f32, v[2][i] as f32)),
        order.map(|i| a[i][i].max(0.0) as f32),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn same(a: &M3, b: &M3) -> bool {
        (0..3).all(|i| a.0[i].dist(b.0[i]) < 2e-3)
    }
    #[test]
    fn turns_survive_the_round_trip() {
        for r in -6..=6 {
            for p in -3..=3 {
                for y in -6..=6 {
                    let m = M3::from_turn(r as f32 * 0.5, p as f32 * std::f32::consts::FRAC_PI_6, y as f32 * 0.5);
                    let (r, p, y) = m.to_turn();
                    assert!(same(&m, &M3::from_turn(r, p, y)), "{m:?}");
                }
            }
        }
    }
    #[test]
    fn dragging_right_from_the_top_flips_it_over() {
        // Looking down the long axis; a quarter turn about the screen's upright
        // axis must lay that axis across the screen.
        let mut m = M3::from_turn(0.0, std::f32::consts::FRAC_PI_2, 0.0);
        for _ in 0..90 {
            m = M3::rot_y(1f32.to_radians()).mul(&m).squared_up();
        }
        let (r, p, y) = m.to_turn();
        let long = M3::from_turn(r, p, y).apply(v3(0.0, 1.0, 0.0));
        assert!(long.x > 0.99, "{long:?}");
    }
}
