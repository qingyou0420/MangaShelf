// Exercise the embedded LAN reader with a mocked transport. No HTTP traffic is generated.
const { JSDOM } = require("jsdom");
const fs = require("node:fs");
const assert = require("node:assert/strict");

async function checkChapterOrder() {
  const template = fs.readFileSync("src-tauri/src/lan_server.rs", "utf8")
    .split("fn render_web_reader_spa_html")[1].split('r##"')[1].split('"##')[0];
  const html = template.replaceAll("{{", "{").replaceAll("}}", "}")
    .replace("{sync_flag}", "true").replace("{logout_btn}", "");
  const { window: w } = new JSDOM(html, {
    url: "http://localhost/", runScripts: "outside-only",
  });
  const doc = w.document;
  const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const calls = [];
  const pages = new Map();
  const queries = new Map();
  const details = new Map();
  let holdDetails = false;
  let timeoutWrite = false;
  let detailCount = 0;
  // Trigger the same timeout branch without sleeping through a network timeout.
  const schedule = w.setTimeout.bind(w);
  w.setTimeout = (fn, ms, ...args) => schedule(fn, ms === 10000 ? 100 : ms, ...args);
  const ok = (data) => ({ status: 200, ok: true, json: async () => data });
  w.fetch = async (url, options) => {
    if (url.startsWith("/api/library")) {
      const params = new URL(url, w.location.href).searchParams;
      assert.equal(params.get("limit"), "60");
      if (params.has("q")) {
        const q = params.get("q");
        return new Promise((resolve) => {
          queries.set(q, () => resolve(ok({ comics: [{ id: q, name: q }] })));
        });
      }
      if (params.get("cursor") === "0:1") return ok({ comics: [{ id: "other", name: "Other" }] });
      return ok({ comics: [{ id: "book", name: "Book", chapterCount: 2 }], collections: [], nextCursor: "0:1" });
    }
    if (url.startsWith("/api/comic?")) {
      detailCount++;
      if (holdDetails) {
        const id = new URL(url, w.location.href).searchParams.get("id");
        return new Promise((resolve) => {
          details.set(id, () => resolve(ok({ comic: { id, name: id }, chapters: [] })));
        });
      }
      return ok({ comic: { id: "book", name: "Book" },
        chapters: [{ id: "A", title: "ONE" }, { id: "B", title: "TWO" }] });
    }
    if (url.startsWith("/api/chapter/pages")) {
      const id = new URL(url, w.location.href).searchParams.get("chapterId");
      return new Promise((resolve) => {
        pages.set(id, () => resolve(ok({ pages: [0, 1].map((index) => ({ index, url: id + "-" + index })) })));
      });
    }
    if (url === "/api/progress") {
      calls.push(JSON.parse(options.body));
      if (timeoutWrite) return new Promise(() => {});
      return ok({});
    }
    throw new Error("Unexpected request " + url);
  };
  try {
    w.localStorage.setItem("ms_lan_mode", "page");
    w.eval(doc.querySelector("script").textContent);
    await delay(10);
    doc.querySelector(".card").click();
    await delay(10);
    const buttons = doc.querySelectorAll(".ch-btn");
    buttons[0].click();
    buttons[1].click();
    pages.get("B")();
    await delay(10);
    pages.get("A")();
    await delay(700);
    const observed = {
      title: doc.getElementById("readerTitle").textContent,
      image: doc.querySelector("#readerStage img").getAttribute("src"),
      postedChapters: calls.map((body) => body.chapterId),
    };
    console.log(observed);
    assert.deepEqual(observed, { title: "Book · TWO", image: "B-0", postedChapters: ["B"] });
    const click = (id) => doc.getElementById(id).click();
    click("zRight");
    click("closeReaderBtn");
    assert.deepEqual(calls.at(-1), { comicId: "book", chapterId: "B", page: 1 });
    assert.equal(detailCount, 1);
    assert.equal(doc.getElementById("resumeBtn").textContent, "继续：TWO");
    click("resumeBtn");
    pages.get("B")();
    await delay(10);
    assert.equal(doc.querySelector("#readerStage img").getAttribute("src"), "B-1");

    timeoutWrite = true;
    click("zLeft");
    click("closeReaderBtn");
    await delay(140);
    assert.equal(doc.getElementById("retrySync").classList.contains("hidden"), false);
    timeoutWrite = false;
    click("retrySync");
    await delay(10);
    assert.deepEqual(calls.at(-1), { comicId: "book", chapterId: "B", page: 0 });
    assert.equal(doc.getElementById("retrySync").classList.contains("hidden"), true);

    click("backShelfBtn");
    click("loadMore");
    await delay(10);
    const cards = doc.querySelectorAll(".card");
    assert.equal(cards.length, 2);
    holdDetails = true;
    cards[0].click();
    cards[1].click();
    details.get("other")();
    await delay(10);
    details.get("book")();
    await delay(10);
    assert.equal(doc.querySelector("#detailHead h2").textContent, "other");

    click("backShelfBtn");
    const search = (query) => {
      const input = doc.getElementById("searchInput");
      input.value = query;
      input.dispatchEvent(new w.Event("input"));
    };
    search("skip");
    search("first");
    await delay(260);
    search("second");
    await delay(260);
    assert.deepEqual([...queries.keys()], ["first", "second"]);
    queries.get("second")();
    await delay(10);
    queries.get("first")();
    await delay(10);
    assert.equal(doc.querySelector(".card .title").textContent, "second");
    console.log("LAN paging, exit flush, timeout retry, detail and search ordering passed.");
  } finally {
    w.close();
  }
}
checkChapterOrder().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
