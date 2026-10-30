//! Generates Rust types from the moomoo OpenD .proto files vendored in proto/ (futu-api 10.11.7108).
//! Uses a vendored protoc so the build needs no system protobuf compiler.

const PROTOS: &[&str] = &["Common", "InitConnect", "KeepAlive", "GetGlobalState", "Qot_Common", "Qot_GetSecuritySnapshot", "Trd_Common", "Trd_GetAccList",
    "Trd_SubAccPush", "Trd_GetFunds", "Trd_GetPositionList", "Trd_GetOrderList", "Trd_GetHistoryOrderList", "Trd_PlaceOrder", "Trd_ModifyOrder", "Trd_UpdateOrder", "Trd_UpdateOrderFill", "Trd_UnlockTrade", "Qot_Sub", "Qot_GetKL"];

fn main() -> std::io::Result<()> {
    let protoc = protoc_bin_vendored::protoc_bin_path().map_err(|e| std::io::Error::other(e.to_string()))?;
    std::env::set_var("PROTOC", protoc);
    let files: Vec<String> = PROTOS.iter().map(|p| format!("proto/{p}.proto")).collect();
    for f in &files { println!("cargo:rerun-if-changed={f}"); }
    prost_build::Config::new().compile_protos(&files, &["proto/"])
}
