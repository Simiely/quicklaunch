//! Win32 资源所有权封装：句柄只在构造时取得、在 Drop 时释放。
//!
//! 这里的原则是「谁拥有、谁释放」：业务代码不再手写 DeleteObject / DestroyIcon /
//! DeleteDC / FreeLibrary / CoUninitialize 分支，避免失败路径、异步回调和 DPI 重建
//! 遗漏释放导致同类资源泄漏。

#![cfg(windows)]

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::Graphics::Gdi::{
    DeleteDC, DeleteObject, HBITMAP, HBRUSH, HDC, HFONT, HPEN,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, DestroyMenu, HICON, HMENU};

macro_rules! owned_gdi {
    ($name:ident, $raw:ty) => {
        #[derive(Debug)]
        pub struct $name(isize);

        impl $name {
            pub fn null() -> Self {
                Self(0)
            }

            /// 接管一个由 Win32 创建、调用方拥有释放责任的句柄。
            /// 传 0 等价于空资源；后续 Drop 不会释放。
            pub unsafe fn from_raw(raw: isize) -> Self {
                Self(raw)
            }

            pub fn raw(&self) -> isize {
                self.0
            }

            pub fn is_null(&self) -> bool {
                self.0 == 0
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                if self.0 != 0 {
                    unsafe {
                        DeleteObject(self.0 as $raw);
                    }
                    self.0 = 0;
                }
            }
        }
    };
}

owned_gdi!(OwnedBitmap, HBITMAP);
owned_gdi!(OwnedBrush, HBRUSH);
owned_gdi!(OwnedPen, HPEN);
owned_gdi!(OwnedFont, HFONT);

/// 图标属于 USER 对象，必须用 DestroyIcon 释放。
#[derive(Debug)]
pub struct OwnedIcon(isize);

impl OwnedIcon {
    pub fn null() -> Self {
        Self(0)
    }

    /// 接管通过 CreateIconFromResourceEx / SHGetFileInfo(SHGFI_ICON) 等取得的自有图标。
    /// 不要用 LoadIconW 的共享图标直接构造，需先 CopyIcon。
    pub unsafe fn from_raw(raw: isize) -> Self {
        Self(raw)
    }

    pub fn raw(&self) -> isize {
        self.0
    }

    pub fn is_null(&self) -> bool {
        self.0 == 0
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                DestroyIcon(self.0 as HICON);
            }
            self.0 = 0;
        }
    }
}

// HICON 是进程级句柄；后台图标线程只负责创建并转移所有权，最终销毁在 UI 线程完成。
unsafe impl Send for OwnedIcon {}
unsafe impl Sync for OwnedIcon {}

/// 内存 DC：必须用 DeleteDC 释放，不能只 ReleaseDC。
pub struct OwnedMemDc(HDC);

impl OwnedMemDc {
    pub unsafe fn from_raw(raw: HDC) -> Self {
        Self(raw)
    }

    pub fn raw(&self) -> HDC {
        self.0
    }

    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

impl Drop for OwnedMemDc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DeleteDC(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// 弹出菜单：DestroyMenu 释放。
pub struct OwnedMenu(HMENU);

impl OwnedMenu {
    pub unsafe fn from_raw(raw: HMENU) -> Self {
        Self(raw)
    }

    pub fn raw(&self) -> HMENU {
        self.0
    }
}

impl Drop for OwnedMenu {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DestroyMenu(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// 进程生命周期内只加载一次的 DLL（uxtheme / gdiplus）。
pub struct OwnedModule(isize);

impl OwnedModule {
    pub unsafe fn from_raw(raw: isize) -> Self {
        Self(raw)
    }

    pub fn raw(&self) -> isize {
        self.0
    }

    pub fn is_null(&self) -> bool {
        self.0 == 0
    }
}

impl Drop for OwnedModule {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                FreeLibrary(self.0 as _);
            }
            self.0 = 0;
        }
    }
}

unsafe impl Send for OwnedModule {}
unsafe impl Sync for OwnedModule {}

/// COM 套间守卫：初始化成功（S_OK / S_FALSE）则析构时配对 CoUninitialize。
pub struct ComApartment {
    active: bool,
}

impl ComApartment {
    pub unsafe fn init_sta() -> Self {
        let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        Self { active: hr >= 0 }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                CoUninitialize();
            }
        }
    }
}