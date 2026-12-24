//! Windows：Hello（人脸 / 指纹 / PIN）优先；Hello 未配置时弹系统凭据框，用 `LogonUserW` 校验当前账户
//! 密码并比对 SID（设计 §4.4）。只有当前账户是空密码时才判为确无凭据；接口出错按环境性不可用。

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{factory, HSTRING};
use windows::Security::Credentials::UI::{UserConsentVerifier, UserConsentVerifierAvailability};
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_CANCELLED, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE,
};
use windows_sys::Win32::Security::Credentials::{
    CredUIParseUserNameW, CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW,
    CREDUIWIN_ENUMERATE_CURRENT_USER, CREDUI_INFOW, CREDUI_MAX_DOMAIN_TARGET_LENGTH,
    CREDUI_MAX_USERNAME_LENGTH, CRED_PACK_PROTECTED_CREDENTIALS,
};
use windows_sys::Win32::Security::{
    CopySid, EqualSid, GetLengthSid, GetTokenInformation, LogonUserW, LookupAccountNameW,
    TokenUser, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, SID_NAME_USE, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::WindowsProgramming::{GetComputerNameW, MAX_COMPUTERNAME_LENGTH};
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

use super::{classify_hello, classify_logon, AuthError};

/// `wincred.h` 的 `CREDUI_MAX_PASSWORD_LENGTH`（512 / 2），windows-sys 没有导出这个宏。
const CREDUI_MAX_PASSWORD_LENGTH: usize = 256;

/// 当前账户是空密码（凭据框提交空密码时识别）。进程内缓存，重启后重新判定。
static BLANK_PASSWORD: AtomicBool = AtomicBool::new(false);

pub(super) fn available() -> bool {
    !BLANK_PASSWORD.load(Ordering::Relaxed)
}

fn hello_available() -> bool {
    UserConsentVerifier::CheckAvailabilityAsync()
        .and_then(|operation| operation.join())
        .is_ok_and(|availability| availability == UserConsentVerifierAvailability::Available)
}

pub(super) async fn biometry() -> Option<&'static str> {
    tokio::task::spawn_blocking(hello_available)
        .await
        .is_ok_and(|available| available)
        .then_some("windowsHello")
}

pub(super) async fn authenticate(hwnd: isize, reason: &str) -> Result<(), AuthError> {
    let reason = reason.to_owned();
    // WinRT 的 `get()` 与凭据框都会阻塞到用户操作完。
    let result = tokio::task::spawn_blocking(move || {
        if hwnd != 0 {
            let mut owner = 0;
            // SAFETY: reads the owner of an HWND supplied by the UI host.
            // Win32 returns zero if the window closed before this worker ran.
            let thread = unsafe { GetWindowThreadProcessId(hwnd as *mut c_void, &mut owner) };
            if thread == 0 || owner != std::process::id() {
                return Err(AuthError::Canceled);
            }
        }
        authenticate_blocking(hwnd as *mut c_void, &reason)
    })
    .await
    .unwrap_or(Err(AuthError::Environment));
    if result == Err(AuthError::Unavailable) {
        BLANK_PASSWORD.store(true, Ordering::Relaxed);
    }
    result
}

fn authenticate_blocking(hwnd: *mut c_void, reason: &str) -> Result<(), AuthError> {
    if !hello_available() {
        return credential_prompt(hwnd, reason);
    }
    let message = HSTRING::from(reason);
    // Windows 11（build 22000）起可把弹窗挂到主窗口；更早的系统取不到这个接口时，退回不带父窗口的
    // 版本（P-D5，弹窗可能不在前台）。
    let verification = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()
        .and_then(|interop| unsafe {
            // SAFETY: hwnd 是仍存活的主窗口句柄或空；接口不保存句柄。
            interop
                .RequestVerificationForWindowAsync(windows::Win32::Foundation::HWND(hwnd), &message)
        })
        .or_else(|_| UserConsentVerifier::RequestVerificationAsync(&message))
        .and_then(|operation| operation.join());
    match verification {
        Ok(result) => classify_hello(result.0).inspect_err(|_| {
            log::warn!("Windows Hello 认证未通过: {}", result.0);
        }),
        Err(error) => {
            log::warn!("Windows Hello 认证不可用: {:#x}", error.code().0);
            Err(AuthError::Environment)
        }
    }
}

/// 第二级：系统凭据框（只列当前用户）→ 解包 → `LogonUserW` → SID 比对。明文密码只在本函数栈上，
/// 用完即清零；凭据框返回的缓冲区清零后 `CoTaskMemFree`。
fn credential_prompt(hwnd: *mut c_void, reason: &str) -> Result<(), AuthError> {
    let caption: Vec<u16> = "Polaris".encode_utf16().chain([0]).collect();
    let message: Vec<u16> = reason.encode_utf16().chain([0]).collect();
    let info = CREDUI_INFOW {
        cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
        hwndParent: hwnd,
        pszMessageText: message.as_ptr(),
        pszCaptionText: caption.as_ptr(),
        hbmBanner: std::ptr::null_mut(),
    };
    let mut package = 0;
    let mut buffer = std::ptr::null_mut();
    let mut size = 0;
    // SAFETY: 入参都指向本函数内存活的缓冲区；pfSave 为空（未请求「记住凭据」复选框）。
    let status = unsafe {
        CredUIPromptForWindowsCredentialsW(
            &info,
            0,
            &mut package,
            std::ptr::null(),
            0,
            &mut buffer,
            &mut size,
            std::ptr::null_mut(),
            CREDUIWIN_ENUMERATE_CURRENT_USER,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_CANCELLED => return Err(AuthError::Canceled),
        code => {
            log::warn!("Windows 凭据框不可用: {code}");
            return Err(AuthError::Environment);
        }
    }
    let mut user = [0u16; CREDUI_MAX_USERNAME_LENGTH as usize + 1];
    let mut domain = [0u16; CREDUI_MAX_DOMAIN_TARGET_LENGTH as usize + 1];
    let mut password = [0u16; CREDUI_MAX_PASSWORD_LENGTH + 1];
    let (mut user_len, mut domain_len, mut password_len) = (
        user.len() as u32,
        domain.len() as u32,
        password.len() as u32,
    );
    // SAFETY: buffer/size 来自上面成功的凭据框调用；三个输出缓冲区的长度如实传入。
    let unpacked = unsafe {
        CredUnPackAuthenticationBufferW(
            CRED_PACK_PROTECTED_CREDENTIALS,
            buffer,
            size,
            user.as_mut_ptr(),
            &mut user_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            password.as_mut_ptr(),
            &mut password_len,
        )
    } != 0;
    // SAFETY: buffer 由凭据框以 CoTaskMemAlloc 分配、长度为 size，此后不再使用。
    unsafe {
        wipe(buffer.cast(), size as usize);
        CoTaskMemFree(buffer);
    }
    let result = if unpacked {
        verify(&user, &domain, &password)
    } else {
        // 多半是输入超出缓冲区长度，由输入决定，按失败处理（不能让超长输入把系统认证降成密码）。
        log::warn!("Windows 凭据解包失败: {}", unsafe { GetLastError() });
        Err(AuthError::Failed)
    };
    // SAFETY: password 是本函数的栈数组。
    unsafe {
        wipe(
            password.as_mut_ptr().cast(),
            std::mem::size_of_val(&password),
        )
    };
    result
}

fn verify(user: &[u16], domain: &[u16], password: &[u16]) -> Result<(), AuthError> {
    let blank = password[0] == 0;
    let mut parsed_user = [0u16; CREDUI_MAX_USERNAME_LENGTH as usize + 1];
    let mut parsed_domain = [0u16; CREDUI_MAX_DOMAIN_TARGET_LENGTH as usize + 1];
    const LOCAL: [u16; 2] = [b'.' as u16, 0];
    // 凭据框多半把账户写成 `域\用户`、域留空：拆开交给 LogonUserW。拆不开时，UPN（含 @）的域必须为空，
    // 本机账户的域用 `.`。
    let (logon_user, logon_domain): (*const u16, *const u16) = if domain[0] != 0 {
        (user.as_ptr(), domain.as_ptr())
    } else if unsafe {
        // SAFETY: user 以 0 结尾；输出缓冲区长度如实传入。
        CredUIParseUserNameW(
            user.as_ptr(),
            parsed_user.as_mut_ptr(),
            parsed_user.len() as u32,
            parsed_domain.as_mut_ptr(),
            parsed_domain.len() as u32,
        )
    } == ERROR_SUCCESS
        && parsed_domain[0] != 0
    {
        (parsed_user.as_ptr(), parsed_domain.as_ptr())
    } else if user.contains(&u16::from(b'@')) {
        (user.as_ptr(), std::ptr::null())
    } else {
        (user.as_ptr(), LOCAL.as_ptr())
    };
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: 三个字符串都以 0 结尾、在本函数内存活。
    let logged_on = unsafe {
        LogonUserW(
            logon_user,
            logon_domain,
            password.as_ptr(),
            LOGON32_LOGON_INTERACTIVE,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )
    } != 0;
    let logon = if logged_on {
        Ok(())
    } else {
        Err(unsafe { GetLastError() })
    };
    let current = process_user_sid();
    let (same_user, local) = match logon {
        Ok(()) => {
            // SAFETY: LogonUserW 成功时 token 是本函数独占的有效句柄。
            let token = unsafe { OwnedHandle::from_raw_handle(token) };
            let same_user = sid_matches(
                current.as_deref(),
                token_user_sid(token.as_raw_handle()).as_deref(),
            );
            (same_user, false)
        }
        // 登录失败时拿不到令牌，按输入的账户名查 SID 比对（只有当前账户的错误才可能算环境性不可用），
        // 并看它是不是本机账户（1327 只对本机账户成立）。
        Err(_) => {
            let account: Vec<u16> = if domain[0] != 0 {
                let end = |s: &[u16]| s.iter().position(|&c| c == 0).unwrap_or(s.len());
                domain[..end(domain)]
                    .iter()
                    .chain(&[u16::from(b'\\')])
                    .chain(&user[..end(user)])
                    .copied()
                    .chain([0])
                    .collect()
            } else {
                user.to_vec()
            };
            let found = account_sid(&account);
            let same_user = sid_matches(
                current.as_deref(),
                found.as_ref().map(|(sid, _)| sid.as_slice()),
            );
            (same_user, found.is_some_and(|(_, local)| local))
        }
    };
    let result = classify_logon(logon, same_user, blank, local);
    if let Err(error) = &result {
        log::warn!(
            "Windows 账户密码校验未通过: {:?} {}",
            error,
            logon.err().unwrap_or(0)
        );
    }
    result
}

fn sid_matches(left: Option<&[usize]>, right: Option<&[usize]>) -> bool {
    match (left, right) {
        // SAFETY: 两个缓冲区都由 Win32 写入了有效 SID，且在比较期间存活。
        (Some(left), Some(right)) => unsafe {
            EqualSid(left.as_ptr() as *mut c_void, right.as_ptr() as *mut c_void) != 0
        },
        _ => false,
    }
}

fn process_user_sid() -> Option<Vec<usize>> {
    let mut raw = std::ptr::null_mut();
    // SAFETY: 伪句柄 GetCurrentProcess 恒有效；成功时 raw 由 OwnedHandle 接管。
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return None;
    }
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    token_user_sid(token.as_raw_handle())
}

/// 令牌所属用户的 SID，原样拷进按 usize 对齐的缓冲区（写法同 `runtime/windows_directory/security.rs`）。
fn token_user_sid(token: HANDLE) -> Option<Vec<usize>> {
    let mut size = 0;
    // SAFETY: 先以空缓冲区查长度，再写进足够大的对齐缓冲区。
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut size) };
    if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER || size == 0 || size > 65536 {
        return None;
    }
    let mut storage = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            storage.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return None;
    }
    // 拷出 SID 本身，与 account_sid 的结果同构（TOKEN_USER 里只是指向同一缓冲区的指针）。
    // SAFETY: GetTokenInformation 成功，缓冲区开头是 TOKEN_USER，其 Sid 指向缓冲区内的有效 SID。
    unsafe {
        let sid = (*storage.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let len = GetLengthSid(sid);
        let mut copy = vec![0usize; (len as usize).div_ceil(std::mem::size_of::<usize>())];
        (CopySid(len, copy.as_mut_ptr().cast(), sid) != 0).then_some(copy)
    }
}

/// 账户名 → (SID, 是否本机账户)。本机账户的引用域就是本机 NetBIOS 名；域账户、取不到本机名时为 false。
fn account_sid(account: &[u16]) -> Option<(Vec<usize>, bool)> {
    let mut sid = vec![0usize; 16]; // SECURITY_MAX_SID_SIZE = 68 字节
    let mut sid_size = std::mem::size_of_val(sid.as_slice()) as u32;
    let mut domain = [0u16; CREDUI_MAX_DOMAIN_TARGET_LENGTH as usize + 1];
    let mut domain_len = domain.len() as u32;
    let mut kind: SID_NAME_USE = 0;
    // SAFETY: account 以 0 结尾；输出缓冲区长度如实传入。
    let found = unsafe {
        LookupAccountNameW(
            std::ptr::null(),
            account.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_size,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        )
    } != 0;
    if !found {
        return None;
    }
    let mut computer = [0u16; MAX_COMPUTERNAME_LENGTH as usize + 1];
    let mut computer_len = computer.len() as u32;
    // SAFETY: 输出缓冲区长度如实传入；成功时 computer_len 为不含结尾 0 的字符数。
    let local = unsafe { GetComputerNameW(computer.as_mut_ptr(), &mut computer_len) } != 0
        && domain[..domain_len as usize] == computer[..computer_len as usize];
    Some((sid, local))
}

/// 用 volatile 写清零，免得编译器把「写完不再读」的清零优化掉（`SecureZeroMemory` 的做法）。
///
/// # Safety
/// `ptr` 指向至少 `len` 字节的可写内存。
unsafe fn wipe(ptr: *mut u8, len: usize) {
    for i in 0..len {
        unsafe { std::ptr::write_volatile(ptr.add(i), 0) };
    }
}
