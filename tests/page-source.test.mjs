import assert from "node:assert/strict";
import test from "node:test";
import { createServer } from "vite";

const SOURCE = `<!doctype html>
<html>
<head>
  <title>Pricing &amp; plans</title>
  <style>.cta { color: red; }</style>
</head>
<body>
  <main>
    <h1>Pricing &amp; plans</h1>
    <section id="free" class="plan">
      <h2>Free</h2>
      <p>For one   person,
         forever.</p>
      <button class="cta">Get started</button>
    </section>
    <section id="team" class="plan">
      <h2>Team</h2>
      <p>For a <b>whole</b> team.</p>
      <button class="cta wide">Get started</button>
    </section>
    <div id="total"></div>
    <ul class="notes"><li></li></ul>
  </main>
  <script>document.getElementById("total").textContent = "Total: " + 3 * 4;</script>
</body>
</html>
`;

/** What the page says about a selection; only what a test cares about is given. */
const spot = (over = {}) => ({ element: "", inside: "", lead: "", before: "", after: "", nth: 0, of: 1, ...over });

test("commented text on a page is found in the page's source", async (t) => {
  const vite = await createServer({ server: { middlewareMode: true, hmr: false, ws: false, watch: null } });
  t.after(() => vite.close());
  const { locate, pageCommentList, formatPageComments } = await vite.ssrLoadModule("/src/lib/chat/pageSource.ts");
  const { docTitle, pageTitle } = await vite.ssrLoadModule("/src/lib/state/docTitle.ts");

  // Once in the source: that line, for sure.
  assert.deepEqual(locate(SOURCE, "Free", spot({ element: "h2" })), { line: 11, sure: true });
  // The page folds white space the source has, and shows `&` for `&amp;`.
  assert.deepEqual(locate(SOURCE, "For one person, forever.", spot()), { line: 12, sure: true });
  // As many times in the source as on the page: the same one, in order.
  assert.deepEqual(locate(SOURCE, "Get started", spot({ nth: 0, of: 2 })), { line: 14, sure: true });
  assert.deepEqual(locate(SOURCE, "Get started", spot({ nth: 1, of: 2 })), { line: 19, sure: true });
  // More times in the source than on the page (the title too): the one in the element it names.
  assert.deepEqual(locate(SOURCE, "Pricing & plans", spot({ element: "h1", nth: 0, of: 1, after: "Free" })), { line: 9, sure: false });
  // Running over a tag, the whole isn't in the source; its first run is.
  assert.deepEqual(locate(SOURCE, "For a whole team.", spot({ lead: "For a ", element: "p" })), { line: 18, sure: true });
  // Written by a script: no words to find, so the element's own id, as a line near it.
  assert.deepEqual(locate(SOURCE, "Total: 12", spot({ element: "div#total" })), { line: 21, sure: false });
  // Or its class, when one element has it.
  assert.deepEqual(locate(SOURCE, "made later", spot({ element: "ul.notes" })), { line: 22, sure: false });
  assert.equal(locate(SOURCE, "made later", spot({ element: "section.plan" })), null, "two have that class");
  assert.equal(locate(SOURCE, "nowhere at all", spot({ element: "span" })), null);
  assert.equal(locate(SOURCE, "nowhere at all", undefined), null);
  // Marks a pattern would read as its own are plain text here.
  assert.deepEqual(locate("a\n(1+1)? [x] $5.00 \\ ^", "(1+1)? [x] $5.00 \\ ^", spot()), { line: 2, sure: true });

  const comment = (over) => ({ id: over.quote, from: 0, to: 1, text: "bigger ", ...over });
  const list = pageCommentList(
    [
      comment({ quote: "Get started", from: 90, page: spot({ element: "button.cta.wide", inside: "main > section#team.plan", nth: 1, of: 2 }) }),
      comment({ quote: "Free", from: 20, page: spot({ element: "h2", inside: "main > section#free.plan" }) }),
      comment({ quote: "Total: 12", from: 120, page: spot({ element: "div#total", inside: "main" }) }),
      comment({ quote: "made  later", from: 130, page: spot({ element: "li", inside: "main > ul.notes" }) }),
      comment({ quote: "bare", from: 140 }),
      comment({ quote: "Old text", from: -1, to: -1, page: spot({ element: "p" }) }),
    ],
    SOURCE,
  );
  assert.equal(
    list,
    [
      '1. Line 11, <h2> in main > section#free.plan, on "Free": bigger',
      '2. Line 19, <button.cta.wide> in main > section#team.plan, on "Get started": bigger',
      '3. Near line 21, <div#total> in main, on "Total: 12": bigger',
      "4. <li> in main > ul.notes, on \"made later\" (not in the file's text; a script may write it): bigger",
      "5. On \"bare\" (not in the file's text; a script may write it): bigger",
      '6. On "Old text" (text since removed): bigger',
    ].join("\n"),
  );
  assert.equal(formatPageComments([], SOURCE, "[a.html](</x/a.html>)"), "Comments on [a.html](</x/a.html>):\n\n");

  // A page's name is its <title>: the same rule as `page_title` in docs.rs.
  assert.equal(pageTitle(SOURCE), "Pricing & plans");
  assert.equal(pageTitle('<TITLE lang="en">A  &lt;b&gt;\n title</TITLE>'), "A <b> title");
  assert.equal(pageTitle("<titles>no</titles><title>yes</title>"), "yes");
  assert.equal(pageTitle("<title>  </title>"), null);
  assert.equal(pageTitle("<title>never closed"), null);
  assert.equal(pageTitle("<h1>Heading</h1>"), null);
  assert.equal(docTitle("# Still a heading"), "Still a heading");
});
