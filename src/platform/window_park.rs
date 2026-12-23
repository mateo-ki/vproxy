//! 「收进托盘」的实现：把窗口**移到屏幕外**并挂上 `WS_EX_TOOLWINDOW`，而不是 `Visible(false)`。
//!
//! 为什么不隐藏：窗口一旦不可绘制，winit 再也收不到 WM_PAINT，`App::update()` 一帧都不跑；
//! 而 eframe 在"最后一次延后重绘到期"时把 `ControlFlow` 设成 Poll，此后没有任何帧能把它设回
//! Wait —— 实测 UI 线程从此 100% 烧满一个核（同一实例：收进托盘前 16 ms/4s，收进去之后
//! 4000 ms/4s，2026-10-13）。移到屏幕外则窗口仍然可绘制：无事件时泵真的睡（实测 0 ms/s），
//! 有事件时能真跑帧，托盘那三条菜单也终于有人消费。
//!
//! 所有跨线程等待的 API 都不在这里出现：park / unpark 都只允许在**拥有窗口的 UI 线程**上调用
//! （`SetWindowPos` 对自己的窗口是同步但不等别人配合）。

/// winit 给真实桌面主窗口用的类名；`Winit Thread Event Target` / `IME` 等辅助窗口另有其名，必须排掉。
pub(crate) const MAIN_WINDOW_CLASS: &str = "Window Class";

/// 停放点：足够远，任何实际显示器布局都不会把窗口拉回可见区域。
pub const PARKED_X: i32 = -32_000;
pub const PARKED_Y: i32 = -32_000;
/// 判定"这个位置是被我们停放的"的阈值：留一点 DPI/取整余量。
#[allow(dead_code)]
pub const PARKED_THRESHOLD: i32 = -20_000;

/// 停放前窗口的位置与大小，unpark 原样还回去。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 纯判据：矩形左上角落在停放区就算"已停放"。单独拎出来是为了能测。
#[allow(dead_code)]
pub fn is_parked_rect(left: i32, top: i32) -> bool {
    left <= PARKED_THRESHOLD && top <= PARKED_THRESHOLD
}

/// 窗口现在到底能不能收到 WM_PAINT。不可绘制的三种情况：隐藏、最小化、被我们停放。
#[allow(dead_code)]
pub fn can_paint(is_visible: bool, iconic: bool, parked: bool) -> bool {
    is_visible && !iconic && !parked
}

#[cfg(windows)]
mod imp {
    use super::{is_parked_rect, Spot, MAIN_WINDOW_CLASS, PARKED_X, PARKED_Y};
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, RedrawWindow, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetClassNameW, GetClientRect, GetSystemMetrics,
        GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, LoadImageW,
        PostMessageW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, GWL_EXSTYLE, GWL_STYLE, HWND_TOP, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED,
        SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW, WM_NULL,
        WM_PAINT, WM_SETICON, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_MINIMIZEBOX,
        WS_SYSMENU,
    };

    /// 本进程的主窗口句柄（按面积取最大的那个非辅助窗口）。
    fn find_main() -> Option<HWND> {
        unsafe extern "system" fn probe(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let pid = GetCurrentProcessId();
            let mut owner = 0u32;
            GetWindowThreadProcessId(hwnd, &mut owner);
            if owner != pid {
                return 1;
            }
            let mut class = [0u16; 64];
            let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
            if len <= 0 {
                return 1;
            }
            if String::from_utf16_lossy(&class[..len as usize]) != MAIN_WINDOW_CLASS {
                return 1;
            }
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return 1;
            }
            let area = (rect.right - rect.left) * (rect.bottom - rect.top);
            let best = &mut *(lparam as *mut (HWND, i32));
            if area > best.1 {
                best.0 = hwnd;
                best.1 = area;
            }
            1
        }

        let mut best: (HWND, i32) = (std::ptr::null_mut(), 0);
        unsafe {
            EnumWindows(Some(probe), &mut best as *mut _ as LPARAM);
        }
        if best.0.is_null() {
            None
        } else {
            Some(best.0)
        }
    }

    fn rect_of(hwnd: HWND) -> Option<RECT> {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        (unsafe { GetWindowRect(hwnd, &mut r) } != 0).then_some(r)
    }

    /// 窗口此刻是不是被停放在屏幕外。找不到窗口时按"没停放"处理（宁可继续跑帧也别乱动）。
    #[allow(dead_code)]
    pub fn parked() -> bool {
        match find_main().and_then(rect_of) {
            Some(r) => is_parked_rect(r.left, r.top),
            None => false,
        }
    }

    /// 窗口框架自检：无边框窗口顶部若被啃掉一块真实非客户区（「幽灵标题栏」），egui 画布
    /// 会整体下移、指针坐标跟着偏移，表现就是窗口顶部一条黑边 + 自绘标题栏按钮点不中
    /// （用户看到的是「UI 错位 / 保存没反应 / 最小化失效」三件套）。
    ///
    /// 注意 winit 在无边框窗口上**故意保留** `WS_CAPTION | WS_THICKFRAME`（给 DWM 阴影/圆角
    /// 用，视觉靠 WM_NCCALCSIZE 抹掉），所以**不能见样式位就剥**：只有客户区相对外框真的
    /// 缩进超过容差（幽灵区实际存在）才动样式位。几何快照永远写进 startup.log，远程机器
    /// 出问题时拿着日志就能对出画布错位多少像素。
    /// 只许在拥有窗口的 UI 线程调用（SetWindowLongPtrW 改样式不是线程安全的）。
    pub fn audit_window_frame() {
        let Some(hwnd) = find_main() else {
            return;
        };
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let mut win = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let mut client = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut win) == 0 || GetClientRect(hwnd, &mut client) == 0 {
                return;
            }
            // GetClientRect 是 0 基坐标，先把客户区左上角换算到屏幕坐标，才好和外框比。
            let mut origin = POINT { x: 0, y: 0 };
            ClientToScreen(hwnd, &mut origin);
            let nc_left = origin.x - win.left;
            let nc_top = origin.y - win.top;
            let nc_right = win.right - (origin.x + client.right - client.left);
            let nc_bottom = win.bottom - (origin.y + client.bottom - client.top);
            // 容差 4px：THICKFRAME 的 1px 量子化边不算幽灵区。
            const PHANTOM_TOLERANCE: i32 = 4;
            let phantom = nc_top > PHANTOM_TOLERANCE || nc_left > PHANTOM_TOLERANCE;
            if phantom && style & (WS_CAPTION as isize) != 0 {
                SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_CAPTION as isize));
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                crate::startup_log(&format!(
                    "[窗口] 自检：幽灵标题栏（顶部 {nc_top}px / 左侧 {nc_left}px），剥掉 WS_CAPTION 并重算框架（hwnd={hwnd:?}，style=0x{style:X}）"
                ));
            } else {
                crate::startup_log(&format!(
                    "[窗口] 自检：无幽灵区（顶 {nc_top}px / 左 {nc_left}px / 右 {nc_right}px / 底 {nc_bottom}px，外框 {}x{}，style=0x{style:X}）",
                    win.right - win.left,
                    win.bottom - win.top,
                ));
            }
        }
    }

    /// 收进托盘：记住位置 -> 挂 `WS_EX_TOOLWINDOW`（任务栏/Alt-Tab 里消失）-> 移到屏幕外。
    /// 返回记下的位置，调用方存着好还原。
    #[repr(C)]
    struct ITaskbarListVtbl {
        pub query_interface: usize,
        pub add_ref: usize,
        pub release: unsafe extern "system" fn(this: *mut core::ffi::c_void) -> u32,
        pub hr_init:
            unsafe extern "system" fn(this: *mut core::ffi::c_void) -> windows_sys::core::HRESULT,
        pub add_tab: unsafe extern "system" fn(
            this: *mut core::ffi::c_void,
            hwnd: HWND,
        ) -> windows_sys::core::HRESULT,
        pub delete_tab: unsafe extern "system" fn(
            this: *mut core::ffi::c_void,
            hwnd: HWND,
        ) -> windows_sys::core::HRESULT,
        pub activate_tab: unsafe extern "system" fn(
            this: *mut core::ffi::c_void,
            hwnd: HWND,
        ) -> windows_sys::core::HRESULT,
        pub set_active_alt: unsafe extern "system" fn(
            this: *mut core::ffi::c_void,
            hwnd: HWND,
        ) -> windows_sys::core::HRESULT,
    }

    #[repr(C)]
    struct ITaskbarList {
        lp_vtbl: *const ITaskbarListVtbl,
    }

    const CLSID_TASKBAR_LIST: windows_sys::core::GUID =
        windows_sys::core::GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090);
    const IID_ITASKBAR_LIST: windows_sys::core::GUID =
        windows_sys::core::GUID::from_u128(0x56fdf342_fd6d_11d0_958a_006097c9a090);

    pub fn set_skip_taskbar(hwnd: HWND, skip: bool) {
        unsafe {
            use windows_sys::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
            let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_TASKBAR_LIST,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_ITASKBAR_LIST,
                &mut ptr,
            );
            if hr != 0 || ptr.is_null() {
                return;
            }
            let tb = ptr as *mut ITaskbarList;
            let vtbl = &*(*tb).lp_vtbl;
            if (vtbl.hr_init)(ptr) == 0 {
                if skip {
                    let _ = (vtbl.delete_tab)(ptr, hwnd);
                } else {
                    let _ = (vtbl.add_tab)(ptr, hwnd);
                }
            }
            let _ = (vtbl.release)(ptr);
        }
    }

    /// 收进托盘：彻底从任务栏剥离（剥离 WS_EX_APPWINDOW、挂 WS_EX_TOOLWINDOW、调 DeleteTab）-> 移到屏幕外。
    /// 返回记下的位置，调用方存着好还原。
    pub fn park() -> Option<Spot> {
        let hwnd = find_main()?;
        let r = rect_of(hwnd)?;
        let spot = Spot {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        };
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            // 关键：必须同时剥离 WS_EX_APPWINDOW 并挂上 WS_EX_TOOLWINDOW，任务栏按钮才会真正消失
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                (ex & !(WS_EX_APPWINDOW as isize)) | (WS_EX_TOOLWINDOW as isize),
            );
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                PARKED_X,
                PARKED_Y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        }
        set_skip_taskbar(hwnd, true);
        crate::platform::trim_working_set();
        crate::startup_log(&format!(
            "[托盘] 窗口停放到屏幕外 {PARKED_X},{PARKED_Y}（原位置 {} , {} , {}x{}，已从任务栏彻底隐藏）",
            spot.x, spot.y, spot.w, spot.h
        ));
        Some(spot)
    }

    /// 放回原处并恢复任务栏图标（摘掉 WS_EX_TOOLWINDOW，恢复 WS_EX_APPWINDOW）。必须在 UI 线程调用。
    pub fn unpark(spot: Spot) -> bool {
        let Some(hwnd) = find_main() else {
            crate::startup_log("[托盘] 还原失败：找不到主窗口");
            return false;
        };
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            // 关键：摘掉 WS_EX_TOOLWINDOW，恢复 WS_EX_APPWINDOW
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                (ex & !(WS_EX_TOOLWINDOW as isize)) | (WS_EX_APPWINDOW as isize),
            );
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
            SetWindowPos(
                hwnd,
                HWND_TOP,
                spot.x,
                spot.y,
                spot.w,
                spot.h,
                SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            RedrawWindow(
                hwnd,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN | RDW_FRAME,
            );
            PostMessageW(hwnd, WM_PAINT, 0, 0);
        }
        audit_window_frame();
        set_skip_taskbar(hwnd, false);
        crate::startup_log(&format!(
            "[托盘] 窗口已还原到 {} , {}（{}x{}，已恢复任务栏显示并强制重绘）",
            spot.x, spot.y, spot.w, spot.h
        ));
        true
    }

    /// 确保主窗口具备 WS_MINIMIZEBOX 和 WS_SYSMENU 样式，以便 Windows DWM 和任务栏
    /// 在最小化与还原该无边框窗口时走标准的系统还原通道并产生重绘通知。
    pub fn ensure_window_sysmenu_and_minimizebox() {
        if let Some(hwnd) = find_main() {
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                let needed = (WS_MINIMIZEBOX | WS_SYSMENU) as isize;
                if (style & needed) != needed {
                    SetWindowLongPtrW(hwnd, GWL_STYLE, style | needed);
                    crate::startup_log(&format!(
                        "[窗口] 已为 hwnd={:?} 补齐 WS_MINIMIZEBOX | WS_SYSMENU 样式",
                        hwnd
                    ));
                }

                // 显式加载并设置任务栏大图标 (ICON_BIG) 与标题栏小图标 (ICON_SMALL)
                let h_mod = GetModuleHandleW(std::ptr::null());
                let cx_big = GetSystemMetrics(SM_CXICON);
                let cy_big = GetSystemMetrics(SM_CYICON);
                let icon_big = LoadImageW(
                    h_mod,
                    1 as _,
                    IMAGE_ICON,
                    cx_big,
                    cy_big,
                    LR_DEFAULTCOLOR | LR_SHARED,
                );
                if !icon_big.is_null() {
                    SendMessageW(hwnd, WM_SETICON, 1, icon_big as LPARAM);
                }
                let cx_sm = GetSystemMetrics(SM_CXSMICON);
                let cy_sm = GetSystemMetrics(SM_CYSMICON);
                let icon_sm = LoadImageW(
                    h_mod,
                    1 as _,
                    IMAGE_ICON,
                    cx_sm,
                    cy_sm,
                    LR_DEFAULTCOLOR | LR_SHARED,
                );
                if !icon_sm.is_null() {
                    SendMessageW(hwnd, WM_SETICON, 0, icon_sm as LPARAM);
                }
            }
        }
    }

    /// 强制唤醒、还原并重绘主窗口。用于从最小化恢复、托盘唤回或失活唤醒。
    pub fn restore_and_repaint_main_window() {
        if let Some(hwnd) = find_main() {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                } else {
                    ShowWindow(hwnd, SW_SHOW);
                }
                BringWindowToTop(hwnd);
                SetForegroundWindow(hwnd);
                SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                RedrawWindow(
                    hwnd,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN | RDW_FRAME,
                );
                PostMessageW(hwnd, WM_PAINT, 0, 0);
            }
            crate::startup_log(&format!(
                "[窗口] 已触发 restore_and_repaint_main_window hwnd={:?}",
                hwnd
            ));
            audit_window_frame();
        }
    }

    /// 向主窗口消息队列投递 WM_NULL 空消息，强制唤醒可能阻塞在 Win32 消息泵中的 UI 线程。
    pub fn wake_main_window_message_loop() {
        if let Some(hwnd) = find_main() {
            unsafe {
                PostMessageW(hwnd, WM_NULL, 0, 0);
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{
    audit_window_frame, ensure_window_sysmenu_and_minimizebox, park,
    restore_and_repaint_main_window, unpark, wake_main_window_message_loop,
};

#[cfg(not(windows))]
pub fn parked() -> bool {
    false
}

#[cfg(not(windows))]
pub fn park() -> Option<Spot> {
    None
}

#[cfg(not(windows))]
pub fn unpark(_spot: Spot) -> bool {
    false
}

#[cfg(not(windows))]
pub fn ensure_window_sysmenu_and_minimizebox() {}

#[cfg(not(windows))]
pub fn audit_window_frame() {}

#[cfg(not(windows))]
pub fn restore_and_repaint_main_window() {}

#[cfg(not(windows))]
pub fn wake_main_window_message_loop() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parked_only_when_actually_off_screen() {
        assert!(is_parked_rect(PARKED_X, PARKED_Y));
        assert!(is_parked_rect(-20_000, -20_000));
        assert!(!is_parked_rect(615, 320), "屏幕内的窗口不算停放");
        assert!(!is_parked_rect(-100, -100), "只是贴边不算停放");
        assert!(!is_parked_rect(1_920, PARKED_Y), "两个轴都要越界");
    }

    #[test]
    fn painting_needs_visibility_and_not_minimized() {
        assert!(can_paint(true, false, false));
        assert!(!can_paint(false, false, false), "隐藏的窗口收不到 WM_PAINT");
        assert!(!can_paint(true, true, false), "最小化同样收不到");
        assert!(!can_paint(true, false, true), "停放的窗口按不可绘制处理");
    }
}
