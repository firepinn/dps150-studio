// SPDX-License-Identifier: GPL-3.0-only
//! The recording as an .xlsx workbook: a header row, then one row per
//! sample with the time as text and voltage and current as numbers.

use std::path::Path;

use rust_xlsxwriter::{Format, Workbook, XlsxError};

pub struct Row {
    pub time: String,
    pub v: f64,
    pub a: f64,
    pub output: String,
    pub mode: String,
    pub protection: String,
}

pub fn write_xlsx(path: &Path, header: &[String; 6], rows: &[Row]) -> Result<(), XlsxError> {
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let bold = Format::new().set_bold();
    let volts = Format::new().set_num_format("0.00");
    let amps = Format::new().set_num_format("0.000");
    for (c, w) in [24.0, 14.0, 14.0, 12.0, 20.0, 20.0].into_iter().enumerate() {
        ws.set_column_width(c as u16, w)?;
    }
    for (c, h) in header.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, h, &bold)?;
    }
    ws.set_freeze_panes(1, 0)?;
    for (i, r) in rows.iter().enumerate() {
        let n = i as u32 + 1;
        ws.write_string(n, 0, &r.time)?;
        ws.write_number_with_format(n, 1, r.v, &volts)?;
        ws.write_number_with_format(n, 2, r.a, &amps)?;
        ws.write_string(n, 3, &r.output)?;
        ws.write_string(n, 4, &r.mode)?;
        ws.write_string(n, 5, &r.protection)?;
    }
    wb.save(path)
}
