//! An independently built peak reducer. The test's inputs and output use
//! hundredths of the same unit. No controller or method implementation linked.
use serde_json::{Value, json};
#[unsafe(no_mangle)]
pub extern "C" fn method_v1() -> u64 {
    pack(b"peak.1")
}
fn pack(data: &[u8]) -> u64 {
    ((data.as_ptr() as u64) << 32) | data.len() as u64
}

#[unsafe(no_mangle)]
pub extern "C" fn reserve(len: u32) -> u32 {
    vec![0u8; len as usize].leak().as_mut_ptr() as u32
}

#[unsafe(no_mangle)]
/// # Safety
/// The host passes exactly the buffer allocated by reserve.
pub unsafe extern "C" fn invoke(addr: u32, len: u32) -> u64 {
    // SAFETY: the one-shot host supplies the complete reserved region.
    let bytes = unsafe { std::slice::from_raw_parts(addr as *const u8, len as usize) };
    let request: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(request["schema"], "reduction/1");
    let body = &request["body"];
    assert_eq!(body["input"]["scale"], 2);
    assert_eq!(body["input"], body["output"]);
    let peak = body["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap().parse::<i64>().unwrap())
        .max()
        .unwrap();
    let value = format!(
        "{}{}.{:02}",
        if peak < 0 { "-" } else { "" },
        peak.unsigned_abs() / 100,
        peak.unsigned_abs() % 100
    );
    let reply = json!({"schema":"reduction-result/1","revision":"peak.1",
        "unit":body["output"]["unit"],"value":value,
        "input_sha":if cfg!(feature="wrong"){Value::String("0".repeat(64))}else{request["input_sha"].clone()}});
    pack(serde_json::to_vec(&reply).unwrap().leak())
}
