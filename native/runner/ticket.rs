use serde_json::Value;
use std::{fs, io::Write, path::PathBuf};
fn path(id: &str) -> Result<PathBuf, String> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Geçersiz görev kimliği".into());
    }
    Ok(std::env::temp_dir().join(format!("newterminal-{id}.json")))
}
#[allow(dead_code)]
pub fn issue(data: &Value) -> Result<String, String> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(h: usize, ptr: *mut u8, len: u32, flags: u32) -> i32;
    }
    let mut bytes = [0u8; 16];
    if unsafe { BCryptGenRandom(0, bytes.as_mut_ptr(), 16, 2) } != 0 {
        return Err("Görev kimliği oluşturulamadı".into());
    }
    let id = format!("{:032x}", u128::from_ne_bytes(bytes));
    let mut f = fs::File::create_new(path(&id)?).map_err(|e| e.to_string())?;
    if let Err(e) = f.write_all(data.to_string().as_bytes()) {
        drop(f);
        discard(&id);
        return Err(e.to_string());
    }
    Ok(id)
}
pub fn discard(id: &str) {
    if let Ok(p) = path(id) {
        let _ = fs::remove_file(p);
    }
}
#[allow(dead_code)]
pub fn take(id: &str) -> Result<Value, String> {
    let p = path(id)?;
    let data = fs::read(&p);
    fs::remove_file(p).map_err(|e| e.to_string())?;
    serde_json::from_slice(&data.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}
#[test]
fn single_use() {
    let v = Value::String("ö ' $HOME\n".repeat(15000));
    let id = issue(&v).unwrap();
    assert_eq!(take(&id).unwrap(), v);
    assert!(take(&id).is_err());
    assert!(path("../bad").is_err());
}
