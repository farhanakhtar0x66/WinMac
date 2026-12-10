//! macOS port: the host's spatial audio stream, kept from failing on a full
//! buffer (`WINMAC_AUDIO_STEADY`, on unless 0).
//!
//! The title renders through Windows spatial audio: a default render endpoint,
//! an `ISpatialAudioClient` on it and one `ISpatialAudioObjectRenderStream`.
//! Each period it calls `BeginUpdatingAudioObjects`, which in Wine asks the
//! stream's audio client for a whole period of buffer. On Windows the stream's
//! event is signalled only once that much is free; under Wine on macOS the
//! event can come early (after a hitch the buffer is still full), and the call
//! fails with `AUDCLNT_E_BUFFER_TOO_LARGE`. The title then drops the stream and
//! builds a new one: 488 times in a 6-minute drive on a 16 GB M5, and Wine
//! never frees the old streams' audio clients, so their timer threads piled up
//! (7, then 39 at the fifth long frame) and the sound broke up worse and worse.
//!
//! Here the enumerator, the default device, its spatial client and the stream
//! are the host's, passed through unchanged, but for one thing: a
//! `BeginUpdatingAudioObjects` that fails with a full buffer is tried again
//! after a millisecond, for up to [`RETRY_FOR`], before the title sees it.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Media::Audio::{
    AUDCLNT_E_BUFFER_TOO_LARGE, AudioObjectType, DEVICE_STATE, EDataFlow, ERole,
    IAudioFormatEnumerator, IMMDevice, IMMDevice_Impl, IMMDeviceCollection, IMMDeviceEnumerator,
    IMMDeviceEnumerator_Impl, IMMNotificationClient, ISpatialAudioClient, ISpatialAudioClient_Impl,
    ISpatialAudioObject, ISpatialAudioObjectRenderStream, ISpatialAudioObjectRenderStream_Impl,
    ISpatialAudioObjectRenderStreamBase_Impl, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX, STGM};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{GUID, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement};

/// How long a full buffer is waited out before the title is told.
const RETRY_FOR: Duration = Duration::from_millis(40);

/// Calls that met a full buffer, and those that still failed after [`RETRY_FOR`].
static WAITED: AtomicU64 = AtomicU64::new(0);
static GAVE_UP: AtomicU64 = AtomicU64::new(0);

/// Whether the host's enumerator is wrapped (`WINMAC_AUDIO_STEADY=0` turns it off).
pub(super) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WINMAC_AUDIO_STEADY").as_deref() != Ok("0"))
}

/// The host's enumerator, its default render device's spatial streams kept steady.
pub(super) fn wrap(host: IMMDeviceEnumerator) -> IMMDeviceEnumerator {
    SteadyEnumerator { host }.into()
}

#[implement(IMMDeviceEnumerator)]
struct SteadyEnumerator {
    host: IMMDeviceEnumerator,
}

impl IMMDeviceEnumerator_Impl for SteadyEnumerator_Impl {
    fn EnumAudioEndpoints(&self, flow: EDataFlow, mask: DEVICE_STATE) -> Result<IMMDeviceCollection> {
        // SAFETY: a plain call on the host's live enumerator.
        unsafe { self.host.EnumAudioEndpoints(flow, mask) }
    }
    fn GetDefaultAudioEndpoint(&self, flow: EDataFlow, role: ERole) -> Result<IMMDevice> {
        // SAFETY: as above.
        let device = unsafe { self.host.GetDefaultAudioEndpoint(flow, role) }?;
        Ok(SteadyDevice { host: device }.into())
    }
    fn GetDevice(&self, id: &PCWSTR) -> Result<IMMDevice> {
        // SAFETY: as above, with the title's id.
        let device = unsafe { self.host.GetDevice(*id) }?;
        Ok(SteadyDevice { host: device }.into())
    }
    fn RegisterEndpointNotificationCallback(&self, client: Ref<IMMNotificationClient>) -> Result<()> {
        // SAFETY: as above, with the title's callback.
        unsafe { self.host.RegisterEndpointNotificationCallback(client.as_ref()) }
    }
    fn UnregisterEndpointNotificationCallback(&self, client: Ref<IMMNotificationClient>) -> Result<()> {
        // SAFETY: as above.
        unsafe { self.host.UnregisterEndpointNotificationCallback(client.as_ref()) }
    }
}

#[implement(IMMDevice)]
struct SteadyDevice {
    host: IMMDevice,
}

impl IMMDevice_Impl for SteadyDevice_Impl {
    fn Activate(&self, iid: *const GUID, context: CLSCTX, params: *const PROPVARIANT, out: *mut *mut c_void) -> Result<()> {
        if iid.is_null() || out.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: the title's GUID, out pointer and parameters, passed to the host's live device.
        unsafe {
            if *iid != ISpatialAudioClient::IID {
                return (Interface::vtable(&self.host).Activate)(Interface::as_raw(&self.host), iid, context, params, out).ok();
            }
            let client: ISpatialAudioClient = self.host.Activate(context, (!params.is_null()).then_some(params))?;
            let wrapped: ISpatialAudioClient = SteadyClient { host: client }.into();
            *out = wrapped.into_raw();
        }
        Ok(())
    }
    fn OpenPropertyStore(&self, access: STGM) -> Result<IPropertyStore> {
        // SAFETY: a plain call on the host's live device.
        unsafe { self.host.OpenPropertyStore(access) }
    }
    fn GetId(&self) -> Result<PWSTR> {
        // SAFETY: as above.
        unsafe { self.host.GetId() }
    }
    fn GetState(&self) -> Result<DEVICE_STATE> {
        // SAFETY: as above.
        unsafe { self.host.GetState() }
    }
}

#[implement(ISpatialAudioClient)]
struct SteadyClient {
    host: ISpatialAudioClient,
}

impl ISpatialAudioClient_Impl for SteadyClient_Impl {
    fn GetStaticObjectPosition(&self, kind: AudioObjectType, x: *mut f32, y: *mut f32, z: *mut f32) -> Result<()> {
        // SAFETY: the title's out pointers, passed to the host's live client.
        unsafe { self.host.GetStaticObjectPosition(kind, x, y, z) }
    }
    fn GetNativeStaticObjectTypeMask(&self) -> Result<AudioObjectType> {
        // SAFETY: a plain call on the host's live client.
        unsafe { self.host.GetNativeStaticObjectTypeMask() }
    }
    fn GetMaxDynamicObjectCount(&self) -> Result<u32> {
        // SAFETY: as above.
        unsafe { self.host.GetMaxDynamicObjectCount() }
    }
    fn GetSupportedAudioObjectFormatEnumerator(&self) -> Result<IAudioFormatEnumerator> {
        // SAFETY: as above.
        unsafe { self.host.GetSupportedAudioObjectFormatEnumerator() }
    }
    fn GetMaxFrameCount(&self, format: *const WAVEFORMATEX) -> Result<u32> {
        // SAFETY: the title's format, passed on.
        unsafe { self.host.GetMaxFrameCount(format) }
    }
    fn IsAudioObjectFormatSupported(&self, format: *const WAVEFORMATEX) -> Result<()> {
        // SAFETY: as above.
        unsafe { self.host.IsAudioObjectFormatSupported(format) }
    }
    fn IsSpatialAudioStreamAvailable(&self, stream: *const GUID, params: *const PROPVARIANT) -> Result<()> {
        // SAFETY: the title's GUID and parameters, passed on.
        unsafe { self.host.IsSpatialAudioStreamAvailable(stream, (!params.is_null()).then_some(params)) }
    }
    fn ActivateSpatialAudioStream(&self, params: *const PROPVARIANT, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if iid.is_null() || out.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: the title's parameters go to the host's live client; the stream it makes is wrapped and
        // handed out as the interface the title asked for.
        unsafe {
            let stream: ISpatialAudioObjectRenderStream = self.host.ActivateSpatialAudioStream(params)?;
            let wrapped: IUnknown = ISpatialAudioObjectRenderStream::from(SteadyStream { host: stream }).into();
            wrapped.query(&*iid, out).ok()
        }
    }
}

#[implement(ISpatialAudioObjectRenderStream)]
struct SteadyStream {
    host: ISpatialAudioObjectRenderStream,
}

impl ISpatialAudioObjectRenderStreamBase_Impl for SteadyStream_Impl {
    fn GetAvailableDynamicObjectCount(&self) -> Result<u32> {
        // SAFETY: a plain call on the host's live stream.
        unsafe { self.host.GetAvailableDynamicObjectCount() }
    }
    fn GetService(&self, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        // SAFETY: the title's GUID and out pointer, passed on.
        unsafe {
            let base: windows::Win32::Media::Audio::ISpatialAudioObjectRenderStreamBase = self.host.cast()?;
            (Interface::vtable(&base).GetService)(Interface::as_raw(&base), iid, out).ok()
        }
    }
    fn Start(&self) -> Result<()> {
        // SAFETY: as above.
        unsafe { self.host.Start() }
    }
    fn Stop(&self) -> Result<()> {
        // SAFETY: as above.
        unsafe { self.host.Stop() }
    }
    fn Reset(&self) -> Result<()> {
        // SAFETY: as above.
        unsafe { self.host.Reset() }
    }
    fn BeginUpdatingAudioObjects(&self, available: *mut u32, frames: *mut u32) -> Result<()> {
        let start = Instant::now();
        let mut waited = false;
        loop {
            // SAFETY: the title's out pointers, passed to the host's live stream.
            let result = unsafe { self.host.BeginUpdatingAudioObjects(available, frames) };
            match result {
                Err(e) if e.code() == AUDCLNT_E_BUFFER_TOO_LARGE && start.elapsed() < RETRY_FOR => {
                    if !waited {
                        waited = true;
                        let n = WAITED.fetch_add(1, Ordering::Relaxed) + 1;
                        if n.is_power_of_two() {
                            tracing::info!(
                                times = n,
                                gave_up = GAVE_UP.load(Ordering::Relaxed),
                                "WINMAC_AUDIO_STEADY: the spatial stream's buffer was full; waited for room instead of failing"
                            );
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) if e.code() == AUDCLNT_E_BUFFER_TOO_LARGE => {
                    GAVE_UP.fetch_add(1, Ordering::Relaxed);
                    return Err(e);
                }
                other => return other,
            }
        }
    }
    fn EndUpdatingAudioObjects(&self) -> Result<()> {
        // SAFETY: a plain call on the host's live stream.
        unsafe { self.host.EndUpdatingAudioObjects() }
    }
}

impl ISpatialAudioObjectRenderStream_Impl for SteadyStream_Impl {
    fn ActivateSpatialAudioObject(&self, kind: AudioObjectType) -> Result<ISpatialAudioObject> {
        // SAFETY: a plain call on the host's live stream.
        unsafe { self.host.ActivateSpatialAudioObject(kind) }
    }
}

