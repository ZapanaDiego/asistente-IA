//! Read-only Google Classroom & Google Drive integration for Carlos University.
//!
//! Includes:
//! - `courses` / `classroom`: active courses, published coursework, student submissions, and top 10 announcements.
//! - `local_deadline`: UTC `dueDate`/`dueTime` conversion to `America/Lima` (`YYYY-MM-DDTHH:MM-05:00`).
//! - `today_tasks`: natural spoken Spanish summary in Arequipa (`America/Lima`) local time.
//! - `download_classroom`: exports Google Docs/Slides (PDF) and Google Sheets (XLSX) and downloads
//!   Drive `alt=media` files into `<dest_root>/Classroom/<curso>/` with per-course `resumen.md`
//!   and global index `resumen.md`.

use crate::oauth::{
    ApiError, UniConfig, api_get_bytes_with_config, api_get_with_config, append_index_md, pages,
    safe_name, safe_pages, unique_path, url_encode, verified_token,
};
use carlos_types::{lima_tz, now_lima};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::thread;

/// Map Google Workspace native MIME types to `(export_mime, file_extension)`.
pub fn google_export_mime(mime: &str) -> Option<(&'static str, &'static str)> {
    match mime {
        "application/vnd.google-apps.document" => Some(("application/pdf", ".pdf")),
        "application/vnd.google-apps.spreadsheet" => Some((
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ".xlsx",
        )),
        "application/vnd.google-apps.presentation" => Some(("application/pdf", ".pdf")),
        _ => None,
    }
}

/// Convert a Classroom `courseWork` item's UTC `dueDate` + `dueTime` (default `23:59` UTC if missing)
/// into an `America/Lima` ISO-8601 string with minute precision (e.g. `"2026-12-15T18:59-05:00"`).
pub fn local_deadline(task: &Value) -> Option<String> {
    let d = task.get("dueDate")?.as_object()?;
    let year = d.get("year")?.as_i64()? as i32;
    let month = d.get("month")?.as_u64()? as u32;
    let day = d.get("day")?.as_u64()? as u32;
    let date = NaiveDate::from_ymd_opt(year, month, day)?;

    let (hours, minutes, seconds) = match task.get("dueTime").and_then(|v| v.as_object()) {
        Some(t) => {
            let h = t.get("hours").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let m = t.get("minutes").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let s = t.get("seconds").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            (h, m, s)
        }
        None => (23, 59, 0),
    };

    let time = NaiveTime::from_hms_opt(hours, minutes, seconds)?;
    let utc_dt = NaiveDateTime::new(date, time).and_utc();
    let lima_dt = utc_dt.with_timezone(&lima_tz());
    Some(lima_dt.format("%Y-%m-%dT%H:%M%:z").to_string())
}

/// Fetch all active Classroom courses with published tasks, submission status, and recent announcements.
pub fn courses(cfg: &UniConfig, token_opt: Option<&str>) -> Result<Value, String> {
    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let root = cfg.classroom_base_url.trim_end_matches('/');
    let courses_url = format!("{root}/courses?courseStates=ACTIVE&studentId=me&pageSize=100");
    let course_list = pages(cfg, &courses_url, token, "courses")?;

    // Process in chunks of 4 threads (matching Python's ThreadPoolExecutor(max_workers=4))
    let mut result_courses = Vec::with_capacity(course_list.len());
    for chunk in course_list.chunks(4) {
        let chunk_results: Vec<Result<Value, String>> = thread::scope(|s| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|course| s.spawn(move || fetch_single_course(cfg, root, token, course)))
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err("Error interno en hilo de Classroom".to_string()))
                })
                .collect()
        });
        for item in chunk_results {
            result_courses.push(item?);
        }
    }

    Ok(json!({ "cursos": result_courses }))
}

/// Alias matching Python's `classroom(token=None)`.
pub fn classroom(cfg: &UniConfig, token_opt: Option<&str>) -> Result<Value, String> {
    courses(cfg, token_opt)
}

fn fetch_single_course(
    cfg: &UniConfig,
    root: &str,
    token: &str,
    course: &Value,
) -> Result<Value, String> {
    let raw_id = course
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Curso de Classroom sin ID".to_string())?;
    let cid = url_encode(raw_id);
    let work_url = format!("{root}/courses/{cid}/courseWork?pageSize=100");
    let subs_url =
        format!("{root}/courses/{cid}/courseWork/-/studentSubmissions?userId=me&pageSize=100");
    let anns_url = format!("{root}/courses/{cid}/announcements?pageSize=15");

    let (works_res, subs_res, anns) = thread::scope(|s| {
        let h_work = s.spawn(|| pages(cfg, &work_url, token, "courseWork"));
        let h_subs = s.spawn(|| pages(cfg, &subs_url, token, "studentSubmissions"));
        let h_anns = s.spawn(|| safe_pages(cfg, &anns_url, token, "announcements"));
        (
            h_work.join().unwrap_or_else(|_| Err("Error en courseWork".to_string())),
            h_subs
                .join()
                .unwrap_or_else(|_| Err("Error en studentSubmissions".to_string())),
            h_anns.join().unwrap_or_default(),
        )
    });

    let works = works_res?;
    let submissions = subs_res?;

    let mut by_work: HashMap<String, &Value> = HashMap::new();
    for item in &submissions {
        if let Some(wid) = item.get("courseWorkId").and_then(|v| v.as_str()) {
            by_work.insert(wid.to_string(), item);
        }
    }

    let mut published_anns: Vec<Value> = anns
        .into_iter()
        .filter(|ann| ann.get("state").and_then(|v| v.as_str()) == Some("PUBLISHED"))
        .map(|ann| {
            let creado = ann
                .get("creationTime")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| ann.get("updateTime").and_then(|v| v.as_str()))
                .unwrap_or("");
            json!({
                "id": ann.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                "texto": ann.get("text").and_then(|v| v.as_str()).unwrap_or("").trim(),
                "creado": creado,
                "enlace": ann.get("alternateLink").and_then(|v| v.as_str()).unwrap_or(""),
            })
        })
        .collect();

    published_anns.sort_by(|a, b| {
        let ca = a.get("creado").and_then(|v| v.as_str()).unwrap_or("");
        let cb = b.get("creado").and_then(|v| v.as_str()).unwrap_or("");
        cb.cmp(ca)
    });
    published_anns.truncate(10);

    let mut tareas = Vec::new();
    for task in &works {
        if task.get("state").and_then(|v| v.as_str()) != Some("PUBLISHED") {
            continue;
        }
        let tid = task.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let sub = by_work.get(tid).copied();
        let estado_entrega = sub
            .and_then(|s| s.get("state"))
            .and_then(|v| v.as_str())
            .unwrap_or("SIN_DATOS");
        let entregada_tarde = sub
            .and_then(|s| s.get("late"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let vence = match local_deadline(task) {
            Some(s) => Value::String(s),
            None => Value::Null,
        };

        tareas.push(json!({
            "titulo": task.get("title").and_then(|v| v.as_str()).unwrap_or("Sin título"),
            "fecha": task.get("dueDate").cloned().unwrap_or(Value::Null),
            "hora": task.get("dueTime").cloned().unwrap_or(Value::Null),
            "vence_arequipa": vence,
            "estado": task.get("state").cloned().unwrap_or(Value::Null),
            "estado_entrega": estado_entrega,
            "entregada_tarde": entregada_tarde,
            "tipo": task.get("workType").cloned().unwrap_or(Value::Null),
            "enlace": task.get("alternateLink").cloned().unwrap_or(Value::Null),
        }));
    }

    Ok(json!({
        "curso": course.get("name").and_then(|v| v.as_str()).unwrap_or("Curso sin nombre"),
        "seccion": course.get("section").and_then(|v| v.as_str()).unwrap_or(""),
        "tareas": tareas,
        "anuncios": published_anns,
    }))
}

fn parse_lima_iso_deadline(value: &str) -> Option<DateTime<Tz>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(value) {
        return Some(dt.with_timezone(&lima_tz()));
    }
    if let Ok(dt) = DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M%:z") {
        return Some(dt.with_timezone(&lima_tz()));
    }
    if let Ok(dt) = DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%:z") {
        return Some(dt.with_timezone(&lima_tz()));
    }
    None
}

/// Natural spoken summary of pending tasks due today in Arequipa (`America/Lima`).
pub fn today_tasks(data: &Value) -> String {
    today_tasks_at(data, now_lima())
}

pub fn today_tasks_at(data: &Value, now: DateTime<Tz>) -> String {
    let today = now.date_naive();
    let mut due_today: Vec<(DateTime<Tz>, String, String, String)> = Vec::new();

    if let Some(cursos) = data.get("cursos").and_then(|v| v.as_array()) {
        for course in cursos {
            let course_name = course
                .get("curso")
                .and_then(|v| v.as_str())
                .unwrap_or("Curso sin nombre");
            if let Some(tareas) = course.get("tareas").and_then(|v| v.as_array()) {
                for task in tareas {
                    let Some(vence_str) = task
                        .get("vence_arequipa")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let estado_entrega = task
                        .get("estado_entrega")
                        .and_then(|v| v.as_str())
                        .unwrap_or("SIN_DATOS");
                    if matches!(estado_entrega, "TURNED_IN" | "RETURNED") {
                        continue;
                    }
                    let Some(due) = parse_lima_iso_deadline(vence_str) else {
                        continue;
                    };
                    if due.date_naive() == today {
                        let title = task
                            .get("titulo")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Sin título")
                            .to_string();
                        due_today.push((
                            due,
                            course_name.to_string(),
                            title,
                            estado_entrega.to_string(),
                        ));
                    }
                }
            }
        }
    }

    due_today.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    if due_today.is_empty() {
        return "No encontré tareas pendientes que venzan hoy en Classroom.".to_string();
    }

    let count = due_today.len();
    let count_text = if count == 1 {
        "Encontré una tarea con entrega hoy".to_string()
    } else {
        format!("Encontré {count} tareas con entrega hoy")
    };

    let upcoming: Vec<&(DateTime<Tz>, String, String, String)> =
        due_today.iter().filter(|item| item.0 >= now).collect();
    let chosen = upcoming
        .first()
        .copied()
        .unwrap_or_else(|| &due_today[0]);
    let (due, course, title, status) = chosen;
    let when = if !upcoming.is_empty() {
        "La próxima es"
    } else {
        "Ya pasó la hora de entrega de"
    };
    let uncertain = if status == "SIN_DATOS" {
        " No pude confirmar el estado de esa entrega."
    } else {
        ""
    };

    let h24 = due.hour();
    let hour12 = match h24 % 12 {
        0 => 12,
        h => h,
    };
    let period = if h24 < 12 {
        "de la mañana"
    } else if h24 < 19 {
        "de la tarde"
    } else {
        "de la noche"
    };
    let spoken_time = format!("{}:{:02} {}", hour12, due.minute(), period);

    format!(
        "{count_text}. {when} {title}, de {course}, a las {spoken_time}, hora de Arequipa.{uncertain}"
    )
}

/// Download or export a single Google Drive file (read-only `GET`).
/// Google Docs/Slides export to `.pdf`, Google Sheets export to `.xlsx`, and binary files use `alt=media`.
pub fn download_drive_file(
    cfg: &UniConfig,
    file_id: &str,
    title_hint: &str,
    token: &str,
    folder: &Path,
) -> Result<String, ApiError> {
    let drive_root = cfg.drive_base_url.trim_end_matches('/');
    let encoded_id = url_encode(file_id);
    let meta_url =
        format!("{drive_root}/files/{encoded_id}?fields=id,name,mimeType&supportsAllDrives=true");

    let meta = match api_get_with_config(cfg, &meta_url, token) {
        Ok(m) => m,
        Err(ApiError::Permission(_)) | Err(ApiError::Unauthorized(_)) => {
            return Err(ApiError::Permission(
                "Falta permiso drive.readonly; ejecuta: carlos-universidad autorizar".to_string(),
            ));
        }
        Err(ApiError::Http(code, _)) => {
            return Err(ApiError::Other(format!(
                "Drive error HTTP {code} para archivo {file_id}"
            )));
        }
        Err(other) => return Err(other),
    };

    let mime = meta.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
    let mut name = meta
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if !title_hint.is_empty() {
                title_hint
            } else {
                file_id
            }
        })
        .to_string();

    let download_url = if let Some((export_mime, ext)) = google_export_mime(mime) {
        if !name.to_lowercase().ends_with(ext) {
            name.push_str(ext);
        }
        format!(
            "{drive_root}/files/{encoded_id}/export?mimeType={}",
            url_encode(export_mime)
        )
    } else {
        format!("{drive_root}/files/{encoded_id}?alt=media&supportsAllDrives=true")
    };

    let blob = api_get_bytes_with_config(cfg, &download_url, token)?;
    let target = unique_path(folder, &name).map_err(ApiError::Other)?;
    fs::write(&target, &blob)
        .map_err(|e| ApiError::Other(format!("No pude guardar {}: {e}", target.display())))?;
    Ok(target.to_string_lossy().into_owned())
}

/// Download/export Classroom coursework & materials into `<dest_root>/Classroom/<curso>/`
/// generating per-course `resumen.md` and updating global `<dest_root>/resumen.md`.
pub fn download_classroom(
    cfg: &UniConfig,
    course_filter: &str,
    dest_root: &Path,
    token_opt: Option<&str>,
) -> Result<Value, String> {
    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let root = cfg.classroom_base_url.trim_end_matches('/');
    let courses_url = format!("{root}/courses?courseStates=ACTIVE&studentId=me&pageSize=100");
    let mut course_list = pages(cfg, &courses_url, token, "courses")?;

    let flt = course_filter.trim().to_lowercase();
    if !flt.is_empty() {
        course_list.retain(|c| {
            let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let section = c.get("section").and_then(|v| v.as_str()).unwrap_or("");
            format!("{name} {section}").to_lowercase().contains(&flt)
        });
    }

    let mut drive_needs_auth = false;
    let mut materials_needs_auth = false;
    let mut exported = Vec::new();
    let filter_label = if course_filter.is_empty() {
        "todos los cursos activos"
    } else {
        course_filter
    };
    let mut index_lines = vec![format!(
        "- **Filtro Classroom:** `{filter_label}` ({} curso(s))",
        course_list.len()
    )];

    for course in &course_list {
        let raw_cid = course
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Curso sin ID".to_string())?;
        let cid = url_encode(raw_cid);
        let cname = course
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Curso sin nombre");
        let cdir = dest_root
            .join("Classroom")
            .join(safe_name(cname, raw_cid, 65));
        fs::create_dir_all(&cdir)
            .map_err(|e| format!("No pude crear carpeta {}: {e}", cdir.display()))?;

        let works_url = format!("{root}/courses/{cid}/courseWork?pageSize=100");
        let works = pages(cfg, &works_url, token, "courseWork")?;

        let mats_url = format!("{root}/courses/{cid}/courseWorkMaterials?pageSize=100");
        let mats = match pages(cfg, &mats_url, token, "courseWorkMaterial") {
            Ok(m) => m,
            Err(_) => {
                materials_needs_auth = true;
                Vec::new()
            }
        };

        let mut downloaded_files = Vec::new();
        let mut seen_drive_ids: HashSet<String> = HashSet::new();
        let mut md = vec![format!("# {cname}"), String::new()];

        if let Some(sec) = course
            .get("section")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            md.push(format!("- **Sección:** {sec}"));
        }
        let now_str = Utc::now()
            .with_timezone(&lima_tz())
            .format("%Y-%m-%d %H:%M")
            .to_string();
        md.push(format!("- **Actualizado:** {now_str} (America/Lima)"));
        md.extend([
            String::new(),
            "## Tareas publicadas".to_string(),
            String::new(),
        ]);

        let files_dir = cdir.join("archivos");

        for task in &works {
            if task.get("state").and_then(|v| v.as_str()) != Some("PUBLISHED") {
                continue;
            }
            let title = task
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Sin título");
            md.push(format!("### {title}"));
            if let Some(deadline) = local_deadline(task) {
                md.push(format!("- **Vence (Arequipa):** `{deadline}`"));
            }
            if let Some(link) = task
                .get("alternateLink")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                md.push(format!("- **Enlace:** {link}"));
            }
            if let Some(desc) = task
                .get("description")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                md.push(format!("\n{}\n", desc.trim()));
            }

            if let Some(materials) = task.get("materials").and_then(|v| v.as_array()) {
                for m in materials {
                    let df = m
                        .get("driveFile")
                        .and_then(|v| v.get("driveFile"))
                        .and_then(|v| v.as_object());
                    let fid = df
                        .and_then(|d| d.get("id"))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty());

                    if let Some(file_id) = fid {
                        if seen_drive_ids.insert(file_id.to_string()) {
                            let df_title = df
                                .and_then(|d| d.get("title"))
                                .and_then(|v| v.as_str())
                                .unwrap_or(file_id);
                            let alt_link = df
                                .and_then(|d| d.get("alternateLink"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("");

                            if !drive_needs_auth {
                                match download_drive_file(cfg, file_id, df_title, token, &files_dir)
                                {
                                    Ok(path) => {
                                        md.push(format!("- **Archivo descargado:** `{path}`"));
                                        downloaded_files.push(path);
                                    }
                                    Err(ApiError::Permission(_)) => {
                                        drive_needs_auth = true;
                                        md.push(format!(
                                            "- **Archivo en Drive (requiere reautorizar):** {df_title} ({alt_link})"
                                        ));
                                    }
                                    Err(exc) => {
                                        md.push(format!("- **No descargado:** {df_title} ({exc})"));
                                    }
                                }
                            } else {
                                md.push(format!(
                                    "- **Archivo en Drive (requiere reautorizar):** {df_title} ({alt_link})"
                                ));
                            }
                        }
                    } else if let Some(link_obj) = m.get("link").and_then(|v| v.as_object()) {
                        let ltitle = link_obj.get("title").and_then(|v| v.as_str()).unwrap_or("");
                        let lurl = link_obj.get("url").and_then(|v| v.as_str()).unwrap_or("");
                        md.push(format!("- **Enlace adjunto:** {ltitle} — {lurl}"));
                    } else if let Some(yt) = m.get("youtubeVideo").and_then(|v| v.as_object()) {
                        let ytitle = yt.get("title").and_then(|v| v.as_str()).unwrap_or("");
                        let yurl = yt
                            .get("alternateLink")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        md.push(format!("- **YouTube:** {ytitle} — {yurl}"));
                    }
                }
            }
            md.push(String::new());
        }

        if !mats.is_empty() {
            md.extend(["## Materiales del curso".to_string(), String::new()]);
            for item in &mats {
                if item.get("state").and_then(|v| v.as_str()) != Some("PUBLISHED") {
                    continue;
                }
                let mtitle = item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Material sin título");
                md.push(format!("### {mtitle}"));
                if let Some(desc) = item
                    .get("description")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    md.push(format!("\n{}\n", desc.trim()));
                }
                if let Some(materials) = item.get("materials").and_then(|v| v.as_array()) {
                    for m in materials {
                        let df = m
                            .get("driveFile")
                            .and_then(|v| v.get("driveFile"))
                            .and_then(|v| v.as_object());
                        let fid = df
                            .and_then(|d| d.get("id"))
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty());

                        if let Some(file_id) = fid {
                            if seen_drive_ids.insert(file_id.to_string()) {
                                let df_title = df
                                    .and_then(|d| d.get("title"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or(file_id);
                                if !drive_needs_auth {
                                    match download_drive_file(
                                        cfg, file_id, df_title, token, &files_dir,
                                    ) {
                                        Ok(path) => {
                                            md.push(format!("- **Material descargado:** `{path}`"));
                                            downloaded_files.push(path);
                                        }
                                        Err(ApiError::Permission(_)) => {
                                            drive_needs_auth = true;
                                            md.push(format!(
                                                "- **Material en Drive (requiere reautorizar):** {df_title}"
                                            ));
                                        }
                                        Err(exc) => {
                                            md.push(format!(
                                                "- **No descargado:** {df_title} ({exc})"
                                            ));
                                        }
                                    }
                                }
                            }
                        } else if let Some(link_obj) = m.get("link").and_then(|v| v.as_object()) {
                            let ltitle =
                                link_obj.get("title").and_then(|v| v.as_str()).unwrap_or("");
                            let lurl = link_obj.get("url").and_then(|v| v.as_str()).unwrap_or("");
                            md.push(format!("- **Enlace:** {ltitle} — {lurl}"));
                        }
                    }
                }
                md.push(String::new());
            }
        }

        let summary_file = cdir.join("resumen.md");
        fs::write(&summary_file, md.join("\n").as_bytes())
            .map_err(|e| format!("No pude escribir {}: {e}", summary_file.display()))?;
        let summary_str = summary_file.to_string_lossy().into_owned();

        index_lines.push(format!(
            "  - **{cname}** — {} archivo(s) descargado(s) → `{summary_str}`",
            downloaded_files.len()
        ));
        exported.push(json!({
            "curso": cname,
            "carpeta": cdir.to_string_lossy(),
            "resumen_md": summary_str,
            "archivos_descargados": downloaded_files,
        }));
    }

    if drive_needs_auth || materials_needs_auth {
        index_lines.push("  - *Nota:* ejecuta `carlos-universidad autorizar` una sola vez para habilitar descarga directa de archivos de Drive/Materiales.".to_string());
    }

    let section_label = if course_filter.is_empty() {
        "todos"
    } else {
        course_filter
    };
    let index_md = append_index_md(
        dest_root,
        &format!("Classroom ({section_label})"),
        &index_lines,
    )?;

    Ok(json!({
        "servicio": "classroom",
        "filtro": course_filter,
        "destino": dest_root.to_string_lossy(),
        "indice_md": index_md,
        "requiere_reautorizar_drive": drive_needs_auth || materials_needs_auth,
        "cursos": exported,
    }))
}
