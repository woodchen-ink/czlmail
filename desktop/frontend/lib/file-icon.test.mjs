import { test } from "node:test";
import assert from "node:assert/strict";

import { fileIcon, fileKind } from "./file-icon.ts";

test("the extension decides, in any letter case", () => {
  assert.equal(fileKind("Faktura.PDF"), "pdf");
  assert.equal(fileKind("smlouva.docx"), "word");
  assert.equal(fileKind("report.xlsx"), "spreadsheet");
  assert.equal(fileKind("data.csv"), "spreadsheet");
  assert.equal(fileKind("deck.pptx"), "presentation");
  assert.equal(fileKind("IMG_0001.HEIC"), "image");
  assert.equal(fileKind("zaloha.tar.gz"), "archive");
  assert.equal(fileKind("forwarded.eml"), "email");
  assert.equal(fileKind("invite.ics"), "calendar");
  assert.equal(fileKind("smime.p7s"), "key");
});

test("the MIME type decides when the extension is unknown", () => {
  assert.equal(fileKind("scan", "application/pdf"), "pdf");
  assert.equal(fileKind("", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"), "spreadsheet");
  assert.equal(fileKind("noname", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"), "word");
  assert.equal(fileKind("noname", "application/vnd.openxmlformats-officedocument.presentationml.presentation"), "presentation");
  assert.equal(fileKind("photo", "image/jpeg"), "image");
  assert.equal(fileKind("ATT00001", "message/rfc822"), "email");
});

test("the extension wins over application/octet-stream", () => {
  assert.equal(fileKind("Tabulka.xlsx", "application/octet-stream"), "spreadsheet");
  assert.equal(fileKind("README", "application/octet-stream"), "other");
  assert.equal(fileKind(undefined), "other");
});

test("only the five common kinds are coloured, from the app's own palette", () => {
  for (const name of ["a.bin", "a.zip", "a.mp4", "a.mp3", "a.eml", "a.ics", "a.vcf"]) {
    assert.equal(fileIcon(name).className, "text-muted-foreground");
  }
  for (const name of ["a.pdf", "a.docx", "a.xlsx", "a.pptx", "a.png"]) {
    assert.match(fileIcon(name).className, /^text-file-(pdf|word|sheet|slides|image)$/);
  }
});
