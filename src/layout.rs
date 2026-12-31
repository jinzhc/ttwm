//! 纯布局引擎——无 Win32、无 IO、可单测。
//!
//! 规格：AGENTS.md「布局语义规范」（2026-12-31 定稿）。
//!
//! - n≤4：顺时针（1 占满；2 左右；3 左列全高+右列上下叠；4 = TL,TR,BR,BL）；
//! - n≥5：均衡网格 cols=ceil(√n)，行优先，末行不满横向拉伸；
//! - 关闭 = 除名（`remove_rank`）后按剩余创建序重算 `slots`，不留洞；
//! - 拖动 = 编辑排名序（`move_to_rank`），其余窗口保持相对创建顺序；
//! - 最小化/最大化 = 临时离开：**槽位保留**——由 WM 层把该窗口继续留在
//!   排名序里（布局不变），本模块不感知窗口状态，只认「排名序」。

/// 归一化槽位矩形 `[fx, fy, fw, fh]`，各分量 ∈ [0,1]。
pub type Slot = [f64; 4];

/// 像素矩形（物理像素）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 窗口工作区（物理像素）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// ceil(√n)——精确整数运算，规避浮点边界（如 √16 可能算出 3.999…）。
fn ceil_sqrt(n: usize) -> usize {
    let mut c = 1;
    while c * c < n {
        c += 1;
    }
    c
}

/// n 个窗口的规范分区（归一化坐标，按排名 0..n-1 排列）。
///
/// 排名 = 存活集合（含最小化/最大化的临时离开者）中的创建顺序位次。
pub fn slots(n: usize) -> Vec<Slot> {
    match n {
        0 => Vec::new(),
        1 => vec![[0.0, 0.0, 1.0, 1.0]],
        2 => vec![[0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 0.5, 1.0]],
        3 => vec![
            [0.0, 0.0, 0.5, 1.0],
            [0.5, 0.0, 0.5, 0.5],
            [0.5, 0.5, 0.5, 0.5],
        ],
        4 => vec![
            [0.0, 0.0, 0.5, 0.5], // 1 TL
            [0.5, 0.0, 0.5, 0.5], // 2 TR
            [0.5, 0.5, 0.5, 0.5], // 3 BR
            [0.0, 0.5, 0.5, 0.5], // 4 BL
        ],
        n => {
            let cols = ceil_sqrt(n);
            let rows = n.div_ceil(cols);
            let mut out = Vec::with_capacity(n);
            let rh = 1.0 / rows as f64;
            for r in 0..rows {
                let y = r as f64 * rh;
                // 满行 cols 个；末行剩余 m 个横向拉伸补满。
                let m = if r + 1 < rows { cols } else { n - cols * (rows - 1) };
                let cw = 1.0 / m as f64;
                for c in 0..m {
                    out.push([c as f64 * cw, y, cw, rh]);
                }
            }
            out
        }
    }
}

fn edge(frac: f64, len: i32) -> i32 {
    (frac * len as f64).round() as i32
}

/// 归一化槽位 → 工作区内的像素矩形。
///
/// 相邻边缘共享同一取整边界（telescoping）→ 无缝、无重叠、无 1px 缝，
/// 且面积和恒等于工作区面积。
pub fn to_pixels(slots: &[Slot], wa: &WorkArea) -> Vec<Rect> {
    slots
        .iter()
        .map(|s| {
            let x0 = edge(s[0], wa.w) + wa.x;
            let x1 = edge(s[0] + s[2], wa.w) + wa.x;
            let y0 = edge(s[1], wa.h) + wa.y;
            let y1 = edge(s[1] + s[3], wa.h) + wa.y;
            Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            }
        })
        .collect()
}

/// 关闭回缩：移除排名 `idx` 的窗口（越界则无操作），返回被移除者。
/// 调用方随后用 `slots(order.len())` 重算——「除名+重算」即规格语义。
pub fn remove_rank<T>(order: &mut Vec<T>, idx: usize) -> Option<T> {
    if idx < order.len() {
        Some(order.remove(idx))
    } else {
        None
    }
}

/// 拖动重排：把排名 `from` 的窗口移到排名 `to`；其余窗口保持相对创建顺序。
/// （规格：拖动 = 编辑「排名序」，不是互换；`to` 越界钳到队尾。）
pub fn move_to_rank<T>(order: &mut Vec<T>, from: usize, to: usize) {
    if from >= order.len() {
        return;
    }
    let w = order.remove(from);
    let to = to.min(order.len());
    order.insert(to, w);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 主屏工作区（实测值）。
    const MAIN: WorkArea = WorkArea { x: 0, y: 0, w: 3840, h: 2076 };
    /// 副屏工作区（实测值）。
    const SUB: WorkArea = WorkArea { x: 3840, y: 287, w: 2560, h: 1516 };

    #[test]
    fn n1_fills_screen() {
        assert_eq!(slots(1), vec![[0.0, 0.0, 1.0, 1.0]]);
    }

    #[test]
    fn n2_left_right() {
        assert_eq!(slots(2), vec![[0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 0.5, 1.0]]);
    }

    #[test]
    fn n3_left_column_plus_right_stack() {
        assert_eq!(
            slots(3),
            vec![
                [0.0, 0.0, 0.5, 1.0],
                [0.5, 0.0, 0.5, 0.5],
                [0.5, 0.5, 0.5, 0.5],
            ]
        );
    }

    #[test]
    fn n4_clockwise_tl_tr_br_bl() {
        assert_eq!(
            slots(4),
            vec![
                [0.0, 0.0, 0.5, 0.5], // TL
                [0.5, 0.0, 0.5, 0.5], // TR
                [0.5, 0.5, 0.5, 0.5], // BR
                [0.0, 0.5, 0.5, 0.5], // BL
            ]
        );
    }

    #[test]
    fn n5_grid_3_plus_2_stretched() {
        let s = slots(5);
        // 行 1：3 等分
        assert_eq!(s[0], [0.0, 0.0, 1.0 / 3.0, 0.5]);
        assert_eq!(s[1], [1.0 / 3.0, 0.0, 1.0 / 3.0, 0.5]);
        assert_eq!(s[2], [2.0 / 3.0, 0.0, 1.0 / 3.0, 0.5]);
        // 行 2：2 个拉伸补满
        assert_eq!(s[3], [0.0, 0.5, 0.5, 0.5]);
        assert_eq!(s[4], [0.5, 0.5, 0.5, 0.5]);
    }

    #[test]
    fn n6_grid_3x2() {
        let s = slots(6);
        assert_eq!(s.len(), 6);
        for (i, r) in s.iter().enumerate() {
            let row = i / 3;
            let col = i % 3;
            assert!((r[0] - col as f64 / 3.0).abs() < 1e-12, "slot {i}");
            assert!((r[1] - row as f64 / 2.0).abs() < 1e-12, "slot {i}");
            assert!((r[2] - 1.0 / 3.0).abs() < 1e-12, "slot {i}");
            assert!((r[3] - 0.5).abs() < 1e-12, "slot {i}");
        }
    }

    #[test]
    fn n7_grid_331_last_row_full_width() {
        let s = slots(7);
        assert_eq!(s[6], [0.0, 2.0 / 3.0, 1.0, 1.0 / 3.0]);
    }

    #[test]
    fn n9_grid_3x3() {
        let s = slots(9);
        assert_eq!(s.len(), 9);
        for (i, r) in s.iter().enumerate() {
            let row = i / 3;
            let col = i % 3;
            assert!((r[0] - col as f64 / 3.0).abs() < 1e-12, "slot {i}");
            assert!((r[1] - row as f64 / 3.0).abs() < 1e-12, "slot {i}");
            assert!((r[2] - 1.0 / 3.0).abs() < 1e-12, "slot {i}");
            assert!((r[3] - 1.0 / 3.0).abs() < 1e-12, "slot {i}");
        }
    }

    #[test]
    fn grid_formula_cols_ceil_sqrt() {
        assert_eq!(ceil_sqrt(1), 1);
        assert_eq!(ceil_sqrt(4), 2);
        assert_eq!(ceil_sqrt(5), 3);
        assert_eq!(ceil_sqrt(9), 3);
        assert_eq!(ceil_sqrt(10), 4);
        assert_eq!(ceil_sqrt(16), 4);
        assert_eq!(ceil_sqrt(17), 5);
    }

    #[test]
    fn slots_count_matches_n() {
        for n in 1..=32 {
            assert_eq!(slots(n).len(), n, "n={n}");
        }
    }

    /// 强性质：像素矩形无缝铺满——面积和恒等于工作区（无洞、无叠、不出界）。
    #[test]
    fn pixel_rects_tile_exactly() {
        for &wa in &[MAIN, SUB] {
            for n in 1..=16 {
                let rects = to_pixels(&slots(n), &wa);
                let area: i64 = rects.iter().map(|r| r.w as i64 * r.h as i64).sum();
                assert_eq!(area, wa.w as i64 * wa.h as i64, "n={n} 面积不闭合");
                for r in &rects {
                    assert!(r.x >= wa.x && r.y >= wa.y, "n={n} 出界 {r:?}");
                    assert!(
                        r.x + r.w <= wa.x + wa.w && r.y + r.h <= wa.y + wa.h,
                        "n={n} 出界 {r:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn n4_pixels_on_main() {
        let rects = to_pixels(&slots(4), &MAIN);
        assert_eq!(rects[0], Rect { x: 0, y: 0, w: 1920, h: 1038 });
        assert_eq!(rects[1], Rect { x: 1920, y: 0, w: 1920, h: 1038 });
        assert_eq!(rects[2], Rect { x: 1920, y: 1038, w: 1920, h: 1038 });
        assert_eq!(rects[3], Rect { x: 0, y: 1038, w: 1920, h: 1038 });
    }

    /// 硬性需求：单屏 9 窗，主屏每窗 ≥1280×692。
    #[test]
    fn nine_windows_readable_on_main() {
        let rects = to_pixels(&slots(9), &MAIN);
        for r in &rects {
            assert!(r.w >= 1280 && r.h >= 692, "9 窗形态不达标 {r:?}");
        }
    }

    /// 规格例子：n=4 关掉 2、3 → 剩 [1,4] 按创建序成 1|4 左右各半。
    #[test]
    fn close_reflow_spec_example() {
        let mut order = vec![1, 2, 3, 4];
        remove_rank(&mut order, 2); // 关 3
        remove_rank(&mut order, 1); // 关 2
        assert_eq!(order, vec![1, 4]);
        assert_eq!(slots(order.len()), vec![[0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 0.5, 1.0]]);
    }

    /// 规格例子：把窗口 4 拖到 TL 分区 → 新序 4,1,2,3。
    #[test]
    fn drag_spec_example() {
        let mut order = vec![1, 2, 3, 4];
        move_to_rank(&mut order, 3, 0);
        assert_eq!(order, vec![4, 1, 2, 3]);
    }

    #[test]
    fn drag_to_middle_shifts_others() {
        let mut order = vec![0, 1, 2, 3, 4];
        move_to_rank(&mut order, 4, 2);
        assert_eq!(order, vec![0, 1, 4, 2, 3]);
    }

    #[test]
    fn drag_bounds_safe() {
        let mut order = vec![1, 2];
        move_to_rank(&mut order, 5, 0); // from 越界：无操作
        assert_eq!(order, vec![1, 2]);
        move_to_rank(&mut order, 1, 99); // to 越界：钳到队尾
        assert_eq!(order, vec![1, 2]);
    }
}