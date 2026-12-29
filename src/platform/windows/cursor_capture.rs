use scrap::{Display, Frame, PixelBuffer, TraitCapturer};
use std::{
    io::{self, ErrorKind},
    marker::PhantomData,
    rc::Rc,
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError},
    time::{Duration, Instant},
};
use windows::{
    core::{factory, IUnknown, Interface, Type, HSTRING},
    Foundation::{
        Metadata::{ApiInformation, IApiInformationStatics},
        TypedEventHandler,
    },
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession, IDirect3D11CaptureFramePoolStatics2,
            IGraphicsCaptureSessionStatics,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::{HANDLE, HMODULE},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::{
                D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
                ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_STAGING,
            },
            Dxgi::{
                Common::{DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_FORMAT_B8G8R8A8_UNORM},
                CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIOutput6,
                DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, DXGI_OUTPUT_DESC,
            },
        },
        System::{
            StationsAndDesktops::{
                CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
                DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, HDESK, UOI_NAME,
            },
            Threading::GetCurrentThreadId,
            WinRT::{
                Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                Graphics::Capture::IGraphicsCaptureItemInterop,
                RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED,
            },
        },
    },
};

pub(crate) fn try_create(
    display: &Display,
    privacy_mode_id: i32,
    portable: bool,
) -> Option<Box<dyn TraitCapturer>> {
    if privacy_mode_id != crate::privacy_mode::INVALID_PRIVACY_MODE_CONN_ID
        || crate::privacy_mode::get_privacy_mode_conn_id()
            .unwrap_or(crate::privacy_mode::INVALID_PRIVACY_MODE_CONN_ID)
            != crate::privacy_mode::INVALID_PRIVACY_MODE_CONN_ID
        || portable
        || !super::is_cur_exe_the_installed()
        || !scrap::codec::enable_directx_capture()
        || !crate::virtual_display_manager::amyuni_idd::is_my_display(&display.name())
    {
        return None;
    }
    match Capture::new(display) {
        Ok(capture) => Some(Box::new(CursorCapturer {
            capture: Some(capture),
            fallback: None,
            display_name: display.name(),
        })),
        Err(error) => {
            hbb_common::throttled_log!(
                Duration::from_secs(5),
                warn,
                "Cursor-free WGC unavailable, retaining original capture: {error}"
            );
            None
        }
    }
}

struct CursorCapturer {
    capture: Option<Capture>,
    fallback: Option<scrap::Capturer>,
    display_name: String,
}

impl TraitCapturer for CursorCapturer {
    fn frame<'a>(&'a mut self, timeout: Duration) -> io::Result<Frame<'a>> {
        if let Some(fallback) = &mut self.fallback {
            return fallback.frame(timeout);
        }
        self.capture
            .as_mut()
            .ok_or_else(|| io::Error::new(ErrorKind::Other, "WGC capture is closed"))?
            .frame(timeout)
    }

    fn cursor_embedded(&self) -> Option<bool> {
        if self.fallback.is_some() {
            None
        } else {
            Some(false)
        }
    }

    fn is_gdi(&self) -> bool {
        self.fallback
            .as_ref()
            .map(TraitCapturer::is_gdi)
            .unwrap_or(false)
    }

    fn set_gdi(&mut self) -> bool {
        if let Some(fallback) = &mut self.fallback {
            return fallback.set_gdi();
        }
        // Preserve the existing fault-recovery contract, without constructing GDI during normal WGC use.
        let result = (|| {
            let display = Display::all()?
                .into_iter()
                .find(|display| display.name() == self.display_name)
                .ok_or_else(|| {
                    io::Error::new(ErrorKind::NotFound, "WGC fallback display was removed")
                })?;
            scrap::Capturer::new(display)
        })();
        match result {
            Ok(mut fallback) => {
                if !fallback.is_gdi() && !fallback.set_gdi() {
                    return false;
                }
                self.fallback = Some(fallback);
                self.capture = None;
                true
            }
            Err(error) => {
                hbb_common::throttled_log!(
                    Duration::from_secs(5),
                    warn,
                    "WGC fault fallback failed: {error}"
                );
                false
            }
        }
    }

    #[cfg(feature = "vram")]
    fn device(&self) -> scrap::AdapterDevice {
        if let Some(fallback) = &self.fallback {
            return fallback.device();
        }
        match &self.capture {
            Some(capture) => scrap::AdapterDevice {
                device: capture.device.as_raw(),
                vendor_id: capture.vendor_id,
                luid: capture.luid,
            },
            None => scrap::AdapterDevice::default(),
        }
    }

    #[cfg(feature = "vram")]
    fn set_output_texture(&mut self, texture: bool) {
        if let Some(fallback) = &mut self.fallback {
            fallback.set_output_texture(texture);
        } else if let Some(capture) = &mut self.capture {
            capture.output_texture = texture;
        }
    }
}

// This guard is last in Capture's field order, so COM objects are released before RoUninitialize.
struct Apartment(PhantomData<Rc<()>>);

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

struct HeldFrame(Direct3D11CaptureFrame);

impl Drop for HeldFrame {
    fn drop(&mut self) {
        if let Err(error) = self.0.Close() {
            hbb_common::throttled_log!(
                Duration::from_secs(5),
                warn,
                "WGC frame close failed: {error}"
            );
        }
    }
}

struct CaptureResources {
    pool: Direct3D11CaptureFramePool,
    session: Option<GraphicsCaptureSession>,
    arrived_token: Option<i64>,
}

impl Drop for CaptureResources {
    fn drop(&mut self) {
        if let Some(token) = self.arrived_token.take() {
            if let Err(error) = self.pool.RemoveFrameArrived(token) {
                hbb_common::throttled_log!(
                    Duration::from_secs(5),
                    warn,
                    "WGC frame handler removal failed: {error}"
                );
            }
        }
        if let Some(session) = self.session.take() {
            if let Err(error) = session.Close() {
                hbb_common::throttled_log!(
                    Duration::from_secs(5),
                    warn,
                    "WGC session close failed: {error}"
                );
            }
        }
        if let Err(error) = self.pool.Close() {
            hbb_common::throttled_log!(
                Duration::from_secs(5),
                warn,
                "WGC pool close failed: {error}"
            );
        }
    }
}

struct Capture {
    texture: Option<ID3D11Texture2D>,
    frame: Option<HeldFrame>,
    resources: CaptureResources,
    _item: GraphicsCaptureItem,
    staging: Option<ID3D11Texture2D>,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    arrived: Receiver<()>,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    output_texture: bool,
    #[cfg(feature = "vram")]
    vendor_id: u32,
    #[cfg(feature = "vram")]
    luid: i64,
    _apartment: Apartment,
}

impl Capture {
    fn new(display: &Display) -> io::Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(win_error)?;
        let apartment = Apartment(PhantomData);
        if !cursor_capture_supported().map_err(win_error)? || !on_default_input_desktop()? {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "Cursor-free WGC requires Windows 10 2004 and the default input desktop",
            ));
        }
        let (adapter, output) = monitor_adapter(&display.name())?;
        let adapter_desc = unsafe { adapter.GetDesc1() }.map_err(win_error)?;
        if adapter_desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "WGC software adapter is not eligible",
            ));
        }
        #[cfg(feature = "vram")]
        let luid = ((adapter_desc.AdapterLuid.HighPart as i64) << 32)
            | adapter_desc.AdapterLuid.LowPart as i64;
        #[cfg(feature = "vram")]
        if display.adapter_luid() != Some(luid) {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "WGC display adapter LUID changed",
            ));
        }
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(win_error)?;
        let device =
            device.ok_or_else(|| io::Error::new(ErrorKind::Other, "D3D11 device was null"))?;
        let context =
            context.ok_or_else(|| io::Error::new(ErrorKind::Other, "D3D11 context was null"))?;
        let multithread: ID3D11Multithread = context.cast().map_err(win_error)?;
        let _previously_protected = unsafe { multithread.SetMultithreadProtected(true) };
        if !unsafe { multithread.GetMultithreadProtected() }.as_bool() {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "D3D11 context multithread protection was not enabled",
            ));
        }
        let dxgi: IDXGIDevice = device.cast().map_err(win_error)?;
        let runtime_device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
                .map_err(win_error)?
                .cast()
                .map_err(win_error)?;
        let interop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(win_error)?;
        let item: GraphicsCaptureItem =
            unsafe { interop.CreateForMonitor(output.Monitor) }.map_err(win_error)?;
        let size = item.Size().map_err(win_error)?;
        if size.Width <= 0
            || size.Height <= 0
            || size.Width as usize != display.width()
            || size.Height as usize != display.height()
        {
            return Err(io::Error::new(
                ErrorKind::ConnectionReset,
                "WGC monitor size changed during creation",
            ));
        }
        let pool_factory =
            factory::<Direct3D11CaptureFramePool, IDirect3D11CaptureFramePoolStatics2>()
                .map_err(win_error)?;
        let mut raw_pool = std::ptr::null_mut();
        unsafe {
            (pool_factory.vtable().CreateFreeThreaded)(
                pool_factory.as_raw(),
                runtime_device.as_raw(),
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                size,
                &mut raw_pool,
            )
            .ok()
        }
        .map_err(win_error)?;
        let pool = unsafe { Direct3D11CaptureFramePool::from_abi(raw_pool) }.map_err(win_error)?;
        let mut resources = CaptureResources {
            pool,
            session: None,
            arrived_token: None,
        };
        resources.session = Some(
            resources
                .pool
                .CreateCaptureSession(&item)
                .map_err(win_error)?,
        );
        let session = resources
            .session
            .as_ref()
            .ok_or_else(|| io::Error::new(ErrorKind::Other, "WGC session was null"))?;
        session
            .SetIsCursorCaptureEnabled(false)
            .map_err(win_error)?;
        if session.IsCursorCaptureEnabled().map_err(win_error)? {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "WGC did not disable embedded cursor",
            ));
        }
        let (sender, arrived) = mpsc::sync_channel(1);
        let handler = TypedEventHandler::new(move |_, _| signal_frame(&sender));
        resources.arrived_token = Some(resources.pool.FrameArrived(&handler).map_err(win_error)?);
        session.StartCapture().map_err(win_error)?;
        Ok(Self {
            texture: None,
            frame: None,
            resources,
            _item: item,
            staging: None,
            context,
            device,
            arrived,
            width: display.width(),
            height: display.height(),
            pixels: Vec::new(),
            output_texture: false,
            #[cfg(feature = "vram")]
            vendor_id: adapter_desc.VendorId,
            #[cfg(feature = "vram")]
            luid,
            _apartment: apartment,
        })
    }

    fn frame(&mut self, timeout: Duration) -> io::Result<Frame<'_>> {
        self.texture = None;
        self.frame = None;
        if !on_default_input_desktop()? {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "WGC input desktop changed",
            ));
        }
        let started = Instant::now();
        let frame = loop {
            // The projected method turns a successful null (no frame) into Error::empty().
            // Use the ABI here to distinguish that from an actual failing HRESULT.
            let mut raw = std::ptr::null_mut();
            unsafe {
                (self.resources.pool.vtable().TryGetNextFrame)(
                    self.resources.pool.as_raw(),
                    &mut raw,
                )
            }
            .ok()
            .map_err(win_error)?;
            if !raw.is_null() {
                break HeldFrame(unsafe { Direct3D11CaptureFrame::from_raw(raw) });
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(ErrorKind::WouldBlock.into());
            }
            match self.arrived.recv_timeout(remaining) {
                Ok(()) => (),
                Err(RecvTimeoutError::Timeout) => return Err(ErrorKind::WouldBlock.into()),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        ErrorKind::ConnectionReset,
                        "WGC frame notifications disconnected",
                    ))
                }
            }
        };
        if !on_default_input_desktop()? {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "WGC input desktop changed while waiting for a frame",
            ));
        }
        let size = frame.0.ContentSize().map_err(win_error)?;
        if size.Width <= 0 || size.Height <= 0 {
            return Err(ErrorKind::WouldBlock.into());
        }
        // The owning video service must rebuild its encoder together with any changed monitor dimensions.
        if size.Width as usize != self.width || size.Height as usize != self.height {
            return Err(io::Error::new(
                ErrorKind::ConnectionReset,
                "WGC monitor resized; recreate capture and encoder",
            ));
        }
        let access: IDirect3DDxgiInterfaceAccess = frame
            .0
            .Surface()
            .map_err(win_error)?
            .cast()
            .map_err(win_error)?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(win_error)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || desc.Width as usize != self.width
            || desc.Height as usize != self.height
            || desc.SampleDesc.Count != 1
            || desc.ArraySize != 1
            || desc.MipLevels != 1
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "WGC returned an incompatible BGRA surface",
            ));
        }
        let texture_device = unsafe { texture.GetDevice() }.map_err(win_error)?;
        if texture_device.cast::<IUnknown>().map_err(win_error)?
            != self.device.cast::<IUnknown>().map_err(win_error)?
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "WGC surface belongs to another D3D11 device",
            ));
        }
        self.frame = Some(frame);
        if self.output_texture {
            let raw = texture.as_raw();
            self.texture = Some(texture);
            return Ok(Frame::Texture((raw, 0)));
        }
        if self.staging.is_none() {
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            unsafe {
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut self.staging))
            }
            .map_err(win_error)?;
        }
        let staging = self
            .staging
            .as_ref()
            .ok_or_else(|| io::Error::new(ErrorKind::Other, "WGC staging texture was null"))?;
        let row_bytes = self
            .width
            .checked_mul(4)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "WGC row size overflow"))?;
        let length = row_bytes
            .checked_mul(self.height)
            .filter(|length| *length <= isize::MAX as usize)
            .ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidData, "WGC pixel buffer size overflow")
            })?;
        self.pixels.resize(length, 0);
        unsafe { self.context.CopyResource(staging, &texture) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(win_error)?;
        let mapped_length = (mapped.RowPitch as usize).checked_mul(self.height);
        if mapped.pData.is_null()
            || (mapped.RowPitch as usize) < row_bytes
            || mapped_length
                .filter(|length| *length <= isize::MAX as usize)
                .is_none()
        {
            unsafe { self.context.Unmap(staging, 0) };
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "WGC staging map has invalid row pitch",
            ));
        }
        for row in 0..self.height {
            let source = unsafe {
                std::slice::from_raw_parts(
                    (mapped.pData as *const u8).add(row * mapped.RowPitch as usize),
                    row_bytes,
                )
            };
            self.pixels[row * row_bytes..(row + 1) * row_bytes].copy_from_slice(source);
        }
        unsafe { self.context.Unmap(staging, 0) };
        unsafe { self.device.GetDeviceRemovedReason() }.map_err(win_error)?;
        Ok(Frame::PixelBuffer(PixelBuffer::with_BGRA(
            &self.pixels,
            self.width,
            self.height,
        )))
    }
}

// Generated static methods cache factories beyond the lifetime of Capture's WinRT apartment.
// Keep these factories scoped so refreshing capture cannot reuse a disconnected factory.
fn cursor_capture_supported() -> windows::core::Result<bool> {
    let metadata = factory::<ApiInformation, IApiInformationStatics>()?;
    let contract_name = HSTRING::from("Windows.Foundation.UniversalApiContract");
    let type_name = HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession");
    let property_name = HSTRING::from("IsCursorCaptureEnabled");
    let mut present = false;
    // UniversalApiContract 10 and cursor control first ship in Windows 10 2004.
    unsafe {
        (metadata.vtable().IsApiContractPresentByMajor)(
            metadata.as_raw(),
            std::mem::transmute_copy(&contract_name),
            10,
            &mut present,
        )
        .ok()?;
    }
    if !present {
        return Ok(false);
    }
    unsafe {
        (metadata.vtable().IsPropertyPresent)(
            metadata.as_raw(),
            std::mem::transmute_copy(&type_name),
            std::mem::transmute_copy(&property_name),
            &mut present,
        )
        .ok()?;
    }
    if !present {
        return Ok(false);
    }
    let session = factory::<GraphicsCaptureSession, IGraphicsCaptureSessionStatics>()?;
    unsafe {
        (session.vtable().IsSupported)(session.as_raw(), &mut present).ok()?;
    }
    Ok(present)
}

fn signal_frame(sender: &SyncSender<()>) -> windows::core::Result<()> {
    match sender.try_send(()) {
        Ok(()) | Err(TrySendError::Full(())) => Ok(()),
        Err(TrySendError::Disconnected(())) => Err(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_ABORT,
        )),
    }
}

fn monitor_adapter(name: &str) -> io::Result<(IDXGIAdapter1, DXGI_OUTPUT_DESC)> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(win_error)?;
    for adapter_index in 0.. {
        let adapter = match unsafe { factory.EnumAdapters1(adapter_index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => return Err(win_error(error)),
        };
        for output_index in 0.. {
            let output = match unsafe { adapter.EnumOutputs(output_index) } {
                Ok(output) => output,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(error) => return Err(win_error(error)),
            };
            let desc = unsafe { output.GetDesc() }.map_err(win_error)?;
            let length = desc
                .DeviceName
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(desc.DeviceName.len());
            if desc.AttachedToDesktop.as_bool()
                && String::from_utf16_lossy(&desc.DeviceName[..length]) == name
            {
                // Retain the existing HDR/WCG capture path until this BGRA8 backend can tone-map it.
                let output6: IDXGIOutput6 = output.cast().map_err(win_error)?;
                if unsafe { output6.GetDesc1() }.map_err(win_error)?.ColorSpace
                    != DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
                {
                    return Err(io::Error::new(
                        ErrorKind::Unsupported,
                        "Cursor-free WGC is limited to SDR output",
                    ));
                }
                return Ok((adapter, desc));
            }
        }
    }
    Err(io::Error::new(
        ErrorKind::NotFound,
        "WGC monitor is not attached to a DXGI adapter",
    ))
}

fn desktop_name(desktop: HDESK) -> io::Result<String> {
    let mut name = [0u16; 256];
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            std::mem::size_of_val(&name) as u32,
            None,
        )
    }
    .map_err(win_error)?;
    let length = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    Ok(String::from_utf16_lossy(&name[..length]))
}

fn on_default_input_desktop() -> io::Result<bool> {
    let current = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.map_err(win_error)?;
    if !desktop_name(current)?.eq_ignore_ascii_case("Default") {
        return Ok(false);
    }
    let input = unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }
        .map_err(win_error)?;
    let name = desktop_name(input);
    unsafe { CloseDesktop(input) }.map_err(win_error)?;
    Ok(name?.eq_ignore_ascii_case("Default"))
}

fn win_error(error: windows::core::Error) -> io::Error {
    io::Error::new(ErrorKind::Other, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_after_winrt_teardown() {
        const CHILD: &str = "POOLAIDESK_WGC_LIFETIME_TEST_CHILD";
        const COMPLETE: &str = "CURSOR_CAPTURE_LIFETIME_COMPLETE iterations=3 frames=0";
        if std::env::var_os(CHILD).is_some() {
            for _ in 0..3 {
                unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.expect("initialize test apartment");
                let _apartment = Apartment(PhantomData);
                cursor_capture_supported()
                    .expect("execute WGC support queries across apartment teardown");
            }
            println!("{COMPLETE}");
            return;
        }
        let result = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "platform::windows::cursor_capture::tests::refresh_after_winrt_teardown",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run isolated WinRT lifetime regression");
        assert!(
            result.status.success(),
            "WinRT refresh child status={} stdout={} stderr={}",
            result.status,
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr),
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains(COMPLETE));
    }
}
