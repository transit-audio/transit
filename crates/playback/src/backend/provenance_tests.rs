//! ADR 0072 rule 2.15: each backend declares how its output stamps know the output delay.

use transit_audio_backend::OutputProvenance::{BufferOnly, NotReported, ReportedByDriver};

/// `each_backend_declares_its_output_provenance`: native ASIO, native WASAPI and cpal ALSA are
/// reported by the driver; cpal on macOS counts its buffer only; native JACK reports none (until
/// ADR 0021 slice 3); no backend can declare a verified figure (the type has no such value). Read
/// from each backend's declaration, never from a device. Negative control: the ASIO backend left
/// on the trait's default (`NotReported`).
#[test]
fn each_backend_declares_its_output_provenance() {
    #[cfg(all(windows, target_pointer_width = "64"))]
    assert_eq!(transit_audio_asio::OUTPUT_PROVENANCE, ReportedByDriver);
    #[cfg(windows)]
    assert_eq!(transit_audio_wasapi::OUTPUT_PROVENANCE, ReportedByDriver);
    #[cfg(all(target_os = "linux", feature = "native-jack"))]
    assert_eq!(transit_audio_jack::OUTPUT_PROVENANCE, NotReported);
    assert_eq!(super::cpal::output_provenance("ALSA"), ReportedByDriver);
    assert_eq!(super::cpal::output_provenance("CoreAudio"), BufferOnly);
    assert_eq!(super::cpal::output_provenance("JACK"), NotReported, "a host not declared reports nothing");
}
