//! A bounding volume hierarchy over boxes: a tree of triangles for each model, and one of
//! instances for the level.

use glam::Vec3;

#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub low: Vec3,
    pub high: Vec3,
}

impl Bounds {
    pub const NONE: Self = Self {
        low: Vec3::INFINITY,
        high: Vec3::NEG_INFINITY,
    };

    #[must_use]
    pub fn with(self, p: Vec3) -> Self {
        Self {
            low: self.low.min(p),
            high: self.high.max(p),
        }
    }

    #[must_use]
    pub fn and(self, o: Self) -> Self {
        Self {
            low: self.low.min(o.low),
            high: self.high.max(o.high),
        }
    }

    fn area(self) -> f32 {
        let d = (self.high - self.low).max(Vec3::ZERO);
        d.x * d.y + d.y * d.z + d.z * d.x
    }

    /// Where a ray enters, if it does before `far`.
    fn enter(&self, from: Vec3, inverse: Vec3, far: f32) -> Option<f32> {
        let (a, b) = ((self.low - from) * inverse, (self.high - from) * inverse);
        // 0 times infinity: the ray runs along that side, so it is between the two all the way.
        let along = a.is_nan_mask() | b.is_nan_mask();
        let near = Vec3::select(along, Vec3::NEG_INFINITY, a.min(b));
        let out = Vec3::select(along, Vec3::INFINITY, a.max(b));
        let near = near.max_element().max(0.0);
        (near <= out.min_element().min(far)).then_some(near)
    }
}

/// `count` items from `first`, or (0) its two children at `first` and the next.
#[derive(Clone, Copy, Debug)]
struct Node {
    bounds: Bounds,
    first: u32,
    count: u32,
}

#[derive(Debug, Default)]
pub struct Bvh {
    nodes: Vec<Node>,
    items: Vec<u32>,
}

const BINS: usize = 12;

impl Bvh {
    #[must_use]
    pub fn new(boxes: &[Bounds]) -> Self {
        if boxes.is_empty() {
            return Self::default();
        }
        let mut items: Vec<u32> = (0..boxes.len() as u32).collect();
        let over = |i: &[u32]| {
            i.iter()
                .fold(Bounds::NONE, |b, &i| b.and(boxes[i as usize]))
        };
        let mid = |i: u32| (boxes[i as usize].low + boxes[i as usize].high) * 0.5;
        let mut nodes = vec![Node {
            bounds: over(&items),
            first: 0,
            count: items.len() as u32,
        }];
        let mut todo = vec![0];
        while let Some(at) = todo.pop() {
            let Node {
                first,
                count,
                bounds,
            } = nodes[at];
            if count <= 3 {
                continue;
            }
            let run = &mut items[first as usize..(first + count) as usize];
            let c = run.iter().fold(Bounds::NONE, |b, &i| b.with(mid(i)));
            let size = c.high - c.low;
            // The cheapest cut by surface area, over a few places on each axis.
            let mut best = (bounds.area() * count as f32, 0, 0);
            for axis in (0..3).filter(|&k| size[k] > 1e-6) {
                let mut bins = [(Bounds::NONE, 0u32); BINS];
                for &i in run.iter() {
                    let b = bin(mid(i)[axis], c.low[axis], size[axis]);
                    bins[b] = (bins[b].0.and(boxes[i as usize]), bins[b].1 + 1);
                }
                for cut in 1..BINS {
                    let side = |b: &[(Bounds, u32)]| {
                        b.iter()
                            .fold((Bounds::NONE, 0), |a, b| (a.0.and(b.0), a.1 + b.1))
                    };
                    let (l, r) = (side(&bins[..cut]), side(&bins[cut..]));
                    if l.1 == 0 || r.1 == 0 {
                        continue;
                    }
                    let cost = l.0.area() * l.1 as f32 + r.0.area() * r.1 as f32;
                    if cost < best.0 {
                        best = (cost, axis, cut);
                    }
                }
            }
            let (_, axis, cut) = best;
            let left = if cut == 0 {
                if count <= 8 {
                    continue;
                }
                run.len() / 2
            } else {
                run.sort_unstable_by_key(|&i| bin(mid(i)[axis], c.low[axis], size[axis]) >= cut);
                run.partition_point(|&i| bin(mid(i)[axis], c.low[axis], size[axis]) < cut)
            };
            let children = nodes.len() as u32;
            for (from, n) in [(0, left), (left, run.len() - left)] {
                nodes.push(Node {
                    bounds: over(&run[from..from + n]),
                    first: first + from as u32,
                    count: n as u32,
                });
            }
            nodes[at].first = children;
            nodes[at].count = 0;
            todo.extend([children as usize, children as usize + 1]);
        }
        Self { nodes, items }
    }

    #[must_use]
    pub fn bounds(&self) -> Bounds {
        self.nodes.first().map_or(Bounds::NONE, |n| n.bounds)
    }

    /// Calls `hit(item, far)` for items whose box the ray meets, near ones first; it returns the
    /// new far end (below 0 to stop).
    pub fn walk(&self, from: Vec3, way: Vec3, mut far: f32, mut hit: impl FnMut(u32, f32) -> f32) {
        let inverse = way.recip();
        let mut stack = [(0u32, 0.0f32); 64];
        let Some(near) = self
            .nodes
            .first()
            .and_then(|n| n.bounds.enter(from, inverse, far))
        else {
            return;
        };
        stack[0] = (0, near);
        let mut depth = 1;
        while depth > 0 {
            depth -= 1;
            let (at, near) = stack[depth];
            if near > far {
                continue;
            }
            let n = self.nodes[at as usize];
            if n.count > 0 {
                for &i in &self.items[n.first as usize..(n.first + n.count) as usize] {
                    far = hit(i, far);
                    if far < 0.0 {
                        return;
                    }
                }
                continue;
            }
            let of = |k: u32| {
                let b = &self.nodes[(n.first + k) as usize].bounds;
                b.enter(from, inverse, far).map(|t| (n.first + k, t))
            };
            let mut push = |x: Option<(u32, f32)>| {
                if let Some(x) = x.filter(|_| depth < 64) {
                    stack[depth] = x;
                    depth += 1;
                }
            };
            match (of(0), of(1)) {
                (Some(a), Some(b)) if a.1 < b.1 => {
                    push(Some(b));
                    push(Some(a));
                }
                (a, b) => {
                    push(a);
                    push(b);
                }
            }
        }
    }
}

fn bin(x: f32, low: f32, size: f32) -> usize {
    (((x - low) / size * BINS as f32) as usize).min(BINS - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ray_along_a_side_of_a_box_meets_it() {
        let b = Bvh::new(&[Bounds {
            low: Vec3::ZERO,
            high: Vec3::ONE,
        }]);
        for x in [0.0, 1.0] {
            let mut found = false;
            b.walk(Vec3::new(x, 0.5, -5.0), Vec3::Z, 1e9, |_, far| {
                found = true;
                far
            });
            assert!(found, "from {x}");
        }
    }

    #[test]
    fn finds_the_nearest_of_many_boxes() {
        let boxes: Vec<_> = (0..500)
            .map(|i| {
                let p = Vec3::new((i % 25) as f32, (i / 25) as f32, ((i * 7) % 13) as f32) * 2.0;
                Bounds {
                    low: p,
                    high: p + 1.0,
                }
            })
            .collect();
        let b = Bvh::new(&boxes);
        for i in 0..500 {
            let from = Vec3::new(
                (i % 25) as f32 * 2.0 + 0.5,
                (i / 25) as f32 * 2.0 + 0.5,
                -5.0,
            );
            let mut found = Vec::new();
            b.walk(from, Vec3::new(1e-9, 1e-9, 1.0), 1e9, |i, far| {
                found.push(i);
                far
            });
            assert!(found.contains(&(i as u32)), "ray {i} missed its box");
        }
    }
}
