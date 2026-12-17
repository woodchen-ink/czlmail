import test from "node:test";
import assert from "node:assert/strict";
import { DraftWindows } from "./draft-windows.ts";

const opened = (label, accountId, ...ids) => ({ type: "draft-window", label, accountId, ids });

test("finds a draft window by any id the draft has had", () => {
  const w = new DraftWindows();
  assert.equal(w.handle(opened("popout-draft-a1-D1", "a1", "D1")), true);
  // autosave: the draft is recreated with a new id; the list may still show the old one
  w.handle(opened("popout-draft-a1-D1", "a1", "D2"));
  assert.equal(w.labelOf("a1", "D1"), "popout-draft-a1-D1");
  assert.equal(w.labelOf("a1", "D2"), "popout-draft-a1-D1");
  assert.equal(w.labelOf("a1", "D3"), "");
  assert.equal(w.labelOf("a2", "D2"), "");
  assert.equal(w.labelOf("a1", ""), "");
});

test("a new message window is known once its first save reports an id", () => {
  const w = new DraftWindows();
  w.handle(opened("popout-draft-new-3", "a1"));
  assert.equal(w.labelOf("a1", ""), "");
  w.handle(opened("popout-draft-new-3", "a1", "N1"));
  assert.equal(w.labelOf("a1", "N1"), "popout-draft-new-3");
});

test("moving the draft to another account starts a fresh id list", () => {
  const w = new DraftWindows();
  w.handle(opened("popout-draft-a1-D1", "a1", "D1"));
  w.handle(opened("popout-draft-a1-D1", "a2", "E1"));
  assert.equal(w.labelOf("a1", "D1"), "");
  assert.equal(w.labelOf("a2", "E1"), "popout-draft-a1-D1");
});

test("closed and forgotten windows are dropped; other messages are ignored", () => {
  const w = new DraftWindows();
  w.handle(opened("x", "a1", "D1"));
  w.handle(opened("y", "a1", "D2"));
  assert.equal(w.handle({ type: "draft-window-closed", label: "x" }), true);
  assert.equal(w.labelOf("a1", "D1"), "");
  w.forget("y");
  assert.equal(w.labelOf("a1", "D2"), "");
  assert.equal(w.handle({ type: "mail-changed", accountId: "a1" }), false);
  assert.equal(w.handle({ type: "draft-windows-query" }), false);
});
