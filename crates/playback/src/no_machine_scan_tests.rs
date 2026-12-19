//! #365: a test never reaches the machine's installed plug-ins. A rig that names a hosted id and
//! sends it to the real factory (`transit_mix::create_instance_for`) instead of its test factory
//! had every VST3 bundle in the machine's folders loaded into the test process. In every test
//! build the hosts' scans keep to the tests' own folders (the hosts' `test-hooks` default); a test
//! that means to scan the machine opts in with `set_scan_extra_dirs_only(false)`.
#![allow(clippy::unwrap_used)]

#[test]
fn a_test_build_refuses_a_hosted_id_no_test_folder_holds_without_scanning_the_machine() {
    // Checked first: with the default broken, nothing below may run (it would load the machine's
    // plug-ins).
    assert!(transit_vst3_host::scan_extra_dirs_only(), "VST3 scans keep to the tests' folders unless a test opts in");
    assert!(transit_clap_host::scan_extra_dirs_only(), "CLAP scans keep to the tests' folders unless a test opts in");
    assert!(transit_mix::create_instance("vst3:0000000000000000000000000000365B", None, 48_000.0, 512, 2).is_none());
    assert!(transit_mix::create_instance("clap:transit.test.held.by.no.folder", None, 48_000.0, 512, 2).is_none());
}
