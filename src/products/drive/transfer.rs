//! 钉盘传输与异步任务：下载凭证解析 + 原子下载（401/403 时刷新凭证重试一次）、钉盘 / 文档空间上传、
//! `query_task` 查询与 copy / move / export 轮询（dws `drive_transfer.go` / `drive_task.go` / `drive_export.go`）。

use std::path::Path;
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::common::{first_string, obj, rerr, unwrap_result, verr, Obj};
use crate::dingtalk::files::{self, DownloadInfo, LocalFile, UploadInfo};
use crate::dingtalk::{DtError, DtResult, ToolCaller};

/// dws `parseDriveDownloadInfo` + `driveDownloadPayload`：`downloadUrl` / `resourceUrl` / `url` /
/// `resourceUrls[0].url`，请求头合并 `headers` 与 `resourceUrls[0].headers`。返回 (下载信息, 业务对象)。
pub(crate) fn parse_download(data: &Value, op: &str) -> DtResult<(DownloadInfo, Obj)> {
    let d = unwrap_result(data);
    let mut headers = d
        .get("headers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut url = first_string(&d, &["downloadUrl", "resourceUrl", "url"]);
    if url.is_empty() {
        if let Some(first) = d
            .get("resourceUrls")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_object)
        {
            url = first_string(first, &["url", "downloadUrl", "resourceUrl"]);
            if let Some(h) = first.get("headers").and_then(Value::as_object) {
                for (k, v) in h {
                    headers.insert(k.clone(), v.clone());
                }
            }
        }
    }
    if url.is_empty() {
        return Err(rerr(op, "missing_download_url", "下载响应没有有效 URL"));
    }
    let name = first_string(&d, &["fileName", "name"]);
    let info = files::parse_download_info(
        &json!({ "resourceUrl": url, "headers": headers, "fileName": name }),
    )?;
    Ok((info, d))
}

/// dws `parseDownloadFileVersion`。
pub(crate) fn download_version(d: &Obj) -> i64 {
    match d.get("version") {
        Some(Value::Number(n)) => n.as_f64().map(|f| f as i64).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// dws `parseDownloadFileSize`。
pub(crate) fn download_size(d: &Obj) -> i64 {
    match d.get("fileSize") {
        Some(Value::Number(n)) => n.as_f64().map(|f| f as i64).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn is_auth_status(e: &DtError) -> bool {
    matches!(e.http_status, Some(401) | Some(403))
}

/// 下载产物。
pub(crate) struct Artifact {
    pub rel: String,
    pub bytes: u64,
    pub payload: Obj,
}

/// 取凭证 → 解析工作目录内的输出路径 → 原子下载；HTTP 401/403 时重新取凭证重试一次
/// （dws `driveTransferDownload` 的凭证刷新；分片 / 并发 / 断点续传未移植）。
pub(crate) async fn download_to(
    caller: &dyn ToolCaller,
    product: &str,
    tool: &str,
    args: &Value,
    cwd: &Path,
    output: &str,
    overwrite: bool,
) -> DtResult<Artifact> {
    let op = format!("{product}/{tool}");
    let data = caller.call(product, tool, args.clone()).await?;
    let (info, payload) = parse_download(&data, &op)?;
    let dest = files::resolve_output_path(cwd, output, &info.url, overwrite, &info.preferred_name)?;
    let bytes = match files::download_atomically(&info, &dest, overwrite).await {
        Ok(n) => n,
        Err(e) if is_auth_status(&e) => {
            let again = caller.call(product, tool, args.clone()).await?;
            let (info2, _) = parse_download(&again, &op)?;
            files::download_atomically(&info2, &dest, overwrite).await?
        }
        Err(e) => return Err(e),
    };
    Ok(Artifact {
        rel: files::rel_path(cwd, &dest),
        bytes,
        payload,
    })
}

/// dws `parseDriveUploadInfo`：`uploadId` + `resourceUrls[0].url/headers` / `resourceUrl` / `uploadUrl`。
pub(crate) fn parse_drive_upload(data: &Value) -> DtResult<UploadInfo> {
    let d = unwrap_result(data);
    let upload_id = d
        .get("uploadId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut url = String::new();
    let mut headers: Option<Vec<(String, String)>> = None;
    if let Some(first) = d
        .get("resourceUrls")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_object)
    {
        url = first
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        headers = Some(str_headers(first.get("headers")));
    }
    for k in ["resourceUrl", "uploadUrl"] {
        if url.is_empty() {
            url = d
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
        }
    }
    if url.is_empty() || upload_id.is_empty() {
        return Err(DtError::api(format!(
            "incomplete drive upload credentials: resourceUrl={url:?}, uploadId={upload_id:?}"
        )));
    }
    Ok(UploadInfo {
        resource_url: url,
        upload_key: upload_id,
        headers: headers.unwrap_or_else(|| str_headers(d.get("headers"))),
    })
}

/// dws `parseUploadInfo`（文档空间）：`resourceUrl` + `uploadKey` + `headers`。
pub(crate) fn parse_doc_upload(data: &Value) -> DtResult<UploadInfo> {
    let d = unwrap_result(data);
    let s = |k: &str| {
        d.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let (url, key) = (s("resourceUrl"), s("uploadKey"));
    if url.is_empty() || key.is_empty() {
        return Err(DtError::api(format!(
            "incomplete upload credentials: resourceUrl={url:?}, uploadKey={key:?}"
        )));
    }
    Ok(UploadInfo {
        resource_url: url,
        upload_key: key,
        headers: str_headers(d.get("headers")),
    })
}

fn str_headers(v: Option<&Value>) -> Vec<(String, String)> {
    v.and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// dws `parseUploadCommitData`：非空 JSON 对象。
pub(crate) fn commit_data(op: &str, v: &Value) -> DtResult<Value> {
    match v {
        Value::Object(m) if !m.is_empty() => Ok(v.clone()),
        Value::Null => Err(DtError::api(format!(
            "{op} returned no business result; remote effect is unknown"
        ))),
        _ => Err(DtError::api(format!(
            "{op} returned an empty JSON object; remote effect is unknown"
        ))),
    }
}

/// 钉盘上传参数（dws `DriveUploadRequest`）。
pub(crate) struct DriveUpload<'a> {
    pub file: &'a LocalFile,
    pub name: &'a str,
    pub space_id: &'a str,
    pub parent_id: &'a str,
    pub overwrite_file: &'a str,
    pub mime_type: &'a str,
}

/// 钉盘上传参数里的目标字段（overwriteFileId 优先于 parentId）。
pub(crate) fn drive_upload_args(u: &DriveUpload, mime: bool) -> Map<String, Value> {
    let mut a = Map::new();
    a.insert("fileName".into(), json!(u.name));
    a.insert("fileSize".into(), json!(u.file.size));
    if !u.space_id.is_empty() {
        a.insert("spaceId".into(), json!(u.space_id));
    }
    if mime && !u.mime_type.is_empty() {
        a.insert("mimeType".into(), json!(u.mime_type));
    }
    if !u.overwrite_file.is_empty() {
        a.insert("overwriteFileId".into(), json!(u.overwrite_file));
    } else if !u.parent_id.is_empty() {
        a.insert("parentId".into(), json!(u.parent_id));
    }
    a
}

/// dws `UploadDriveFileData`：`drive/get_upload_info` → PUT（401/403 刷新凭证重试一次）→ `drive/commit_upload`。
/// `commit` 由调用方执行（便于走 dry_run / 日志）；这里返回 commit 参数。
pub(crate) async fn drive_upload_put(
    caller: &dyn ToolCaller,
    u: &DriveUpload<'_>,
) -> DtResult<Map<String, Value>> {
    let step1 = Value::Object(drive_upload_args(u, true));
    let cred = caller
        .call("drive", "get_upload_info", step1.clone())
        .await?;
    let mut info = parse_drive_upload(&cred)?;
    if let Err(e) = files::put_file(&info, u.file, files::FILE_PUT_TIMEOUT).await {
        if !is_auth_status(&e) {
            return Err(decorate_size(e));
        }
        let again = caller.call("drive", "get_upload_info", step1).await?;
        info = parse_drive_upload(&again)?;
        files::put_file(&info, u.file, files::FILE_PUT_TIMEOUT)
            .await
            .map_err(decorate_size)?;
    }
    let mut commit = drive_upload_args(u, false);
    commit.insert("uploadId".into(), json!(info.upload_key));
    // 键顺序与 dws 一致：fileName, fileSize, uploadId, spaceId, overwriteFileId|parentId
    let mut ordered = Map::new();
    for k in [
        "fileName",
        "fileSize",
        "uploadId",
        "spaceId",
        "overwriteFileId",
        "parentId",
    ] {
        if let Some(v) = commit.remove(k) {
            ordered.insert(k.into(), v);
        }
    }
    Ok(ordered)
}

/// dws `decorateUploadSizeError`：413 补充容量提示。
fn decorate_size(e: DtError) -> DtError {
    if e.http_status == Some(413) {
        let msg = format!(
            "{}\n提示: 文件大小可能超出空间容量或上传上限，请确认文件大小、清理空间或联系管理员调整容量后重试",
            e.message
        );
        return DtError { message: msg, ..e };
    }
    e
}

/// dws `docFileUploadInfoArgs`。
pub(crate) fn doc_upload_info_args(
    name: &str,
    size: u64,
    folder: &str,
    workspace: &str,
    overwrite: &str,
) -> Value {
    let mut a = Map::new();
    a.insert("fileSize".into(), json!(size));
    if !name.is_empty() {
        a.insert("name".into(), json!(name));
    }
    if !workspace.is_empty() {
        a.insert("workspaceId".into(), json!(workspace));
    }
    if !overwrite.is_empty() {
        a.insert("overwriteNodeId".into(), json!(overwrite));
    } else if !folder.is_empty() {
        a.insert("folderId".into(), json!(folder));
    }
    Value::Object(a)
}

/// dws `UploadDocSpaceFileData` 前两步：`doc/get_file_upload_info` → PUT；返回 `doc/commit_uploaded_file` 参数。
pub(crate) async fn doc_upload_put(
    caller: &dyn ToolCaller,
    f: &LocalFile,
    name: &str,
    workspace: &str,
    folder: &str,
    overwrite: &str,
    convert: bool,
) -> DtResult<Map<String, Value>> {
    let cred = caller
        .call(
            "doc",
            "get_file_upload_info",
            doc_upload_info_args(name, f.size, folder, workspace, overwrite),
        )
        .await?;
    let info = parse_doc_upload(&cred)?;
    files::put_file(&info, f, files::FILE_PUT_TIMEOUT)
        .await
        .map_err(decorate_size)?;
    let mut c = Map::new();
    c.insert("uploadKey".into(), json!(info.upload_key));
    c.insert("name".into(), json!(name));
    c.insert("fileSize".into(), json!(f.size));
    if !workspace.is_empty() {
        c.insert("workspaceId".into(), json!(workspace));
    }
    if !overwrite.is_empty() {
        c.insert("overwriteNodeId".into(), json!(overwrite));
    } else if !folder.is_empty() {
        c.insert("folderId".into(), json!(folder));
    }
    if convert {
        c.insert("convertToOnlineDoc".into(), json!(true));
    }
    Ok(c)
}

/* ---------------- 异步任务 ---------------- */

/// dws `NormalizeStatus`。
pub(crate) fn normalize_status(raw: &str) -> &'static str {
    match raw.trim().to_uppercase().as_str() {
        "PENDING" | "QUEUED" => "PENDING",
        "PROCESSING" | "RUNNING" | "IN_PROGRESS" => "PROCESSING",
        "SUCCESS" | "SUCCEED" | "SUCCEEDED" | "DONE" | "FINISHED" | "COMPLETE" | "COMPLETED" => {
            "SUCCESS"
        }
        "FAILED" | "FAILURE" | "ERROR" => "FAILED",
        "PARTIAL_FAILED" | "PARTIALLY_FAILED" => "PARTIAL_FAILED",
        "TIMEOUT" => "TIMEOUT",
        _ => "PROCESSING",
    }
}

/// dws `QueryTask`：`drive/query_task {taskId, taskType}` → `TaskResult` JSON。
pub(crate) async fn query_task(
    caller: &dyn ToolCaller,
    task_id: &str,
    task_type: &str,
) -> DtResult<Value> {
    let data = caller
        .call(
            "drive",
            "query_task",
            json!({ "taskId": task_id, "taskType": task_type }),
        )
        .await
        .map_err(|e| DtError {
            message: format!("查询任务失败: {}", e.message),
            ..e
        })?;
    let d = unwrap_result(&data);
    if d.get("success").and_then(Value::as_bool) == Some(false) {
        let msg = d
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("MCP 工具调用返回业务错误");
        return Err(DtError::api(msg));
    }
    let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or_default();
    let mut out = Map::new();
    out.insert("id".into(), json!(task_id));
    out.insert("type".into(), json!(task_type));
    out.insert("status".into(), json!(normalize_status(s("status"))));
    for k in ["resultUrl", "resultName", "message", "createTime"] {
        if !s(k).is_empty() {
            out.insert(k.into(), json!(s(k)));
        }
    }
    Ok(Value::Object(out))
}

/// dws `taskPollInterval`：1~5 次 2s，6~10 次 5s，11~20 次 10s，之后 15s。`override_ms` 覆盖固定间隔。
pub(crate) fn poll_interval(attempt: u32, override_ms: Option<u64>) -> Duration {
    if let Some(ms) = override_ms {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(match attempt {
        0..=5 => 2,
        6..=10 => 5,
        11..=20 => 10,
        _ => 15,
    })
}

const MAX_POLLS: u32 = 30;

/// dws `pollCopyMoveTask`：最多 30 次；SUCCESS / PARTIAL_FAILED 返回结果，FAILED / TIMEOUT 报错。
pub(crate) async fn poll_copy_move(
    caller: &dyn ToolCaller,
    task_type: &str,
    task_id: &str,
    interval_ms: Option<u64>,
) -> DtResult<Value> {
    for attempt in 1..=MAX_POLLS {
        tokio::time::sleep(poll_interval(attempt, interval_ms)).await;
        let r = query_task(caller, task_id, task_type)
            .await
            .map_err(|e| DtError {
                message: format!("查询任务失败 (taskId={task_id}): {}", e.message),
                ..e
            })?;
        let msg = r["message"].as_str().unwrap_or_default().to_string();
        match r["status"].as_str().unwrap_or_default() {
            "SUCCESS" | "PARTIAL_FAILED" => return Ok(r),
            "FAILED" if msg.is_empty() => {
                return Err(DtError::api(format!("任务失败 (taskId={task_id})")))
            }
            "FAILED" => return Err(DtError::api(format!("任务失败 (taskId={task_id}): {msg}"))),
            "TIMEOUT" if msg.is_empty() => {
                return Err(DtError::api(format!("任务超时 (taskId={task_id})")))
            }
            "TIMEOUT" => return Err(DtError::api(format!("任务超时 (taskId={task_id}): {msg}"))),
            _ => {}
        }
    }
    Err(DtError::api(format!(
        "任务仍在处理中 (taskId={task_id})，请稍后使用 dws drive task get --type {task_type} --id {task_id} 手动查询"
    )))
}

fn retryable_query(e: &DtError) -> bool {
    e.is_transient() || e.message.starts_with("解析 query_task 响应失败")
}

/// dws `pollDriveExportJob`：返回 (downloadUrl, resultName)。网络类查询失败继续轮询。
pub(crate) async fn poll_export(
    caller: &dyn ToolCaller,
    job_id: &str,
    interval_ms: Option<u64>,
) -> DtResult<(String, String)> {
    let mut last: Option<DtError> = None;
    for attempt in 1..=MAX_POLLS {
        tokio::time::sleep(poll_interval(attempt, interval_ms)).await;
        let r = match query_task(caller, job_id, "export").await {
            Ok(r) => r,
            Err(e) if retryable_query(&e) => {
                last = Some(e);
                continue;
            }
            Err(e) => {
                return Err(DtError {
                    message: format!("查询导出任务失败 (taskId={job_id}): {}", e.message),
                    ..e
                })
            }
        };
        let s = |k: &str| r[k].as_str().unwrap_or_default().to_string();
        match s("status").as_str() {
            "SUCCESS" => {
                if s("resultUrl").is_empty() {
                    return Err(DtError::api(format!(
                        "导出成功但 downloadUrl 为空 (taskId={job_id})"
                    )));
                }
                return Ok((s("resultUrl"), s("resultName")));
            }
            st @ ("FAILED" | "PARTIAL_FAILED") => {
                let m = s("message");
                return Err(DtError::api(if m.is_empty() {
                    format!("导出任务失败 (taskId={job_id}, status={st})")
                } else {
                    m
                }));
            }
            "TIMEOUT" => return Err(DtError::api(format!("导出任务超时 (taskId={job_id})"))),
            _ => {}
        }
    }
    let base = format!(
        "导出任务超时：已轮询 {MAX_POLLS} 次仍在处理中 (taskId={job_id})，请稍后使用 dws drive task get --type export --id {job_id} 手动查询"
    );
    Err(DtError::api(match last {
        Some(e) => format!("{base}；最后一次查询错误: {}", e.message),
        None => base,
    }))
}

/// dws `parseExportSubmitResult`。
pub(crate) fn export_job_id(v: &Value) -> DtResult<String> {
    let d = unwrap_result(v);
    if d.get("success").and_then(Value::as_bool) == Some(false) {
        let m = d
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("提交导出任务失败");
        return Err(DtError::api(m));
    }
    let id = d.get("jobId").and_then(Value::as_str).unwrap_or_default();
    if id.is_empty() {
        return Err(DtError::api(format!(
            "submit_export_job 未返回 jobId，响应: {v}"
        )));
    }
    Ok(id.to_string())
}

/// 读取 `taskId`（`result.taskId` 或顶层）。
pub(crate) fn task_id_of(v: &Value) -> String {
    let d = unwrap_result(v);
    let top = obj(v);
    d.get("taskId")
        .or_else(|| top.get("taskId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// 本地上传文件：工作目录内、非空普通文件（dws `resolveDriveUploadInput`）。
pub(crate) fn upload_input(cwd: &Path, raw: &str, allow_empty: bool) -> DtResult<LocalFile> {
    if raw.trim().is_empty() {
        return Err(verr("--file 只接受工作目录内的相对文件路径"));
    }
    let abs = files::safe_input_path(cwd, raw)?;
    let f = files::local_file_meta(&abs)?;
    if !allow_empty && f.size == 0 {
        return Err(verr("--file 必须是非空普通文件"));
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_payload_variants() {
        let (i, _) = parse_download(
            &json!({ "result": { "resourceUrls": [{ "url": "https://a.example/x.pdf", "headers": { "H": "1" } }], "fileName": "r.pdf" } }),
            "drive/download_file",
        )
        .unwrap();
        assert_eq!(i.url, "https://a.example/x.pdf");
        assert_eq!(i.headers, vec![("H".to_string(), "1".to_string())]);
        assert_eq!(i.preferred_name, "r.pdf");
        assert!(parse_download(&json!({ "result": {} }), "x").is_err());
        let u = parse_drive_upload(&json!({ "result": { "uploadId": "u1", "resourceUrls": [{ "url": "https://p", "headers": { "k": "v" } }] } })).unwrap();
        assert_eq!(
            (u.resource_url.as_str(), u.upload_key.as_str()),
            ("https://p", "u1")
        );
        assert!(parse_drive_upload(&json!({ "uploadId": "u" })).is_err());
        assert_eq!(normalize_status("done"), "SUCCESS");
        assert_eq!(normalize_status("weird"), "PROCESSING");
        assert_eq!(poll_interval(7, None), Duration::from_secs(5));
    }
}
