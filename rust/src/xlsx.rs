//! Excel export, mirroring the Python app's workbook layout (Summary + one sheet per
//! table, with the side lists next to their tables).

use std::path::Path;

use rust_xlsxwriter::{Format, Workbook, XlsxAlign, XlsxColor};

use crate::analyse::{summary_rows, table_defs, top_lists, Cell, Data, NOTE_TEXT};

const DATE_FMT: &str = "yyyy-mm-dd hh:mm:ss";
const NUM_FMT: &str = "#,##0";

fn header_format() -> Format {
    Format::new()
        .set_bold()
        .set_font_color(XlsxColor::RGB(0xFFFFFF))
        .set_background_color(XlsxColor::RGB(0x1F3A5F))
        .set_align(XlsxAlign::Center)
}

fn write_table(
    ws: &mut rust_xlsxwriter::Worksheet,
    headers: &[String],
    rows: &[crate::analyse::CellRow],
    start_row: u32,
    start_col: u16,
) -> (u32, u16) {
    let hf = header_format();
    let plain = Format::new();
    let date_fmt = Format::new().set_num_format(DATE_FMT);
    let num_fmt = Format::new().set_num_format(NUM_FMT);
    for (i, h) in headers.iter().enumerate() {
        let _ = ws.write_string(start_row, start_col + i as u16, h, &hf);
    }
    let mut max_row = start_row;
    let mut max_col = start_col + headers.len().saturating_sub(1) as u16;
    for (r, row) in rows.iter().enumerate() {
        let rr = start_row + 1 + r as u32;
        max_row = rr;
        for (i, cell) in row.iter().enumerate() {
            let cc = start_col + i as u16;
            if cc > max_col {
                max_col = cc;
            }
            match cell {
                Cell::Date(Some(d)) => {
                    let _ = ws.write_datetime(rr, cc, *d, &date_fmt);
                }
                Cell::Date(None) | Cell::Empty => {}
                Cell::Int(v) => {
                    let f = if v.unsigned_abs() >= 1000 { &num_fmt } else { &plain };
                    let _ = ws.write_number(rr, cc, *v as f64, f);
                }
                Cell::Float(v) => {
                    let f = if v.abs() >= 1000.0 { &num_fmt } else { &plain };
                    let _ = ws.write_number(rr, cc, *v, f);
                }
                Cell::Text(s) => {
                    let _ = ws.write_string(rr, cc, s, &plain);
                }
            }
        }
    }
    let _ = &mut max_row;
    (max_row, max_col)
}

fn autosize(ws: &mut rust_xlsxwriter::Worksheet, rows: &[crate::analyse::CellRow], headers: &[String]) {
    let ncols = headers.len().max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
    for c in 0..ncols {
        let mut width = headers.get(c).map(|h| h.len()).unwrap_or(0);
        for r in rows.iter().take(500) {
            if let Some(cell) = r.get(c) {
                let len = match cell {
                    Cell::Date(Some(_)) => 19,
                    _ => cell.fmt().len(),
                };
                width = width.max(len);
            }
        }
        let _ = ws.set_column_width(c as u16, (width.min(60) + 3) as f64);
    }
}

pub fn save_workbook(data: &Data, handle: &str, out: &Path, n_files: usize) -> Result<(), String> {
    let mut wb = Workbook::new_from_path(out);
    let bold = Format::new().set_bold();
    let italic = Format::new().set_italic();
    let italic_bold = Format::new().set_italic().set_bold();
    let title_fmt = Format::new().set_bold().set_font_size(16);

    let rows = summary_rows(data);
    {
        let ws = wb.add_worksheet();
        ws.set_name("Summary").map_err(|e| e.to_string())?;
        let _ = ws.write_string(0, 0, &format!("Star Citizen Stats - {handle}"), &title_fmt);
        let _ = ws.write_string(
            1, 0,
            &format!("Updated {} from {n_files} log file(s). Times are your local time.",
                     chrono::Local::now().format("%Y-%m-%d %H:%M")),
            &plain(),
        );
        let header_rows: Vec<crate::analyse::CellRow> = rows.iter()
            .map(|(n, v)| vec![Cell::Text(n.clone()), v.clone()]).collect();
        write_table(ws, &["Stat".into(), "Value".into()], &header_rows, 3, 0);
        let note_row = 3 + header_rows.len() as u32 + 2;
        let _ = ws.write_string(note_row, 0, NOTE_TEXT, &italic);
        let _ = ws.write_string(note_row + 1, 0, &crate::analyse::scope_text(data), &italic_bold);
        let mut col = 3u16;
        for (title, counter) in top_lists(data) {
            let _ = ws.write_string(2, col, &title, &bold);
            let trows: Vec<crate::analyse::CellRow> = counter.iter().take(10)
                .map(|(n, c)| vec![Cell::Text(n.clone()), Cell::Int(*c)]).collect();
            write_table(ws, &["Name".into(), "Count".into()], &trows, 3, col);
            col += 3;
        }
        autosize(ws, &header_rows, &["Stat".into(), "Value".into()]);
    }

    for def in table_defs(data) {
        let ws = wb.add_worksheet();
        ws.set_name(&def.title).map_err(|e| e.to_string())?;
        write_table(ws, &def.headers, &def.rows, 0, 0);
        let mut col = (def.headers.len() + 1) as u16;
        for (eh, er) in &def.extras {
            write_table(ws, eh, er, 0, col);
            col += (eh.len() + 1) as u16;
        }
        autosize(ws, &def.rows, &def.headers);
    }

    wb.close().map_err(|e| e.to_string())
}

fn plain() -> Format {
    Format::new()
}
