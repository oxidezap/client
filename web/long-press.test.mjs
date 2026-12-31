import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

// The canvas is the whole interface and the loading notice under it is
// the only DOM text. If any layer of the page stays selectable, a
// touch long-press selects the page instead of reaching the app as a
// secondary press (issue #402).
const html = readFileSync(new URL("./index.html", import.meta.url), "utf8");
const style = html.match(/<style>([\s\S]*?)<\/style>/)[1];

function rule(selector) {
    const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const match = style.match(new RegExp(`(^|})\\s*${escaped}\\s*\\{([^}]*)\\}`));
    assert.ok(match, `missing ${selector} rule`);
    return match[2];
}

for (const selector of ["html,\n      body", "canvas"]) {
    test(`${selector.replace(/\s+/g, " ")} cannot be selected or called out`, () => {
        const declarations = rule(selector);
        assert.match(declarations, /-webkit-user-select:\s*none/);
        assert.match(declarations, /(^|[^-])user-select:\s*none/);
        assert.match(declarations, /-webkit-touch-callout:\s*none/);
    });
}
