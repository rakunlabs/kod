"use strict";

const EVERY = 1000;
const $ = (id) => document.getElementById(id);

// The address without the token can stay in the history of the browser. A reload still finds it.
if (location.hash.length > 1) {
  sessionStorage.setItem("token", location.hash.slice(1));
  history.replaceState(null, "", location.pathname);
}
const token = sessionStorage.getItem("token") ?? "";

// Answers that were on their way before a change would show the old state again.
let changes = 0;
let shown = "";

function problem(text) {
  $("problem").textContent = text;
  $("problem").hidden = !text;
}

async function ask(path, body) {
  const headers = { Authorization: `Bearer ${token}` };
  const options = { headers };
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    Object.assign(options, { method: "POST", body: JSON.stringify(body) });
  }
  const answer = await fetch(`api/${path}`, options);
  if (answer.status === 401) {
    $("room").hidden = true;
    throw new Error("Open the whole address that kod host has printed. It is another one after each start.");
  }
  return answer;
}

function personRow(person, state) {
  const row = document.createElement("li");
  const name = document.createElement("span");
  name.textContent = person.name;
  // Only accounts can be known again, so the others can do what everybody can.
  const account = state.accounts.find(([id]) => id === person.id)?.[1];
  const own = [];
  if (account) {
    name.textContent += ` @${account.name}`;
    const write = state.writers[account.id] ?? state.rights.write;
    const writes = document.createElement("button");
    writes.textContent = write ? "Writes" : "Reads";
    writes.title = write ? "Let them only read" : "Let them write";
    writes.setAttribute("aria-label", `${person.name}: ${writes.title}`);
    writes.addEventListener("click", () => {
      const { id, name } = person;
      change("writes", { id, name, write: !write }, "This could not be changed.").catch(report);
    });
    own.push(writes);
  }
  const remove = document.createElement("button");
  remove.textContent = "Remove";
  remove.setAttribute("aria-label", `Remove ${person.name}`);
  remove.addEventListener("click", () => askRemove(person));
  row.append(name, ...own, remove);
  return row;
}

function show(state) {
  document.title = `${state.project} - kod`;
  $("project").textContent = state.project;
  $("dot").classList.toggle("online", state.online);
  $("state-text").textContent = state.online ? "Connected" : state.why || "Connecting…";
  $("link").value = state.link;
  $("nobody").hidden = state.people.length > 0;
  $("people").replaceChildren(...state.people.map((person) => personRow(person, state)));
  $("write").checked = state.rights.write;
  $("copies").checked = state.copies;
  for (const choice of document.getElementsByName("agents")) {
    choice.checked = choice.value === state.rights.agents;
  }
  $("room").hidden = false;
}

async function load() {
  const before = changes;
  const answer = await ask("state");
  const text = await answer.text();
  problem("");
  // The same again would take the focus from a button.
  if (before === changes && text !== shown) {
    shown = text;
    show(JSON.parse(text));
  }
}

async function change(path, body, failed) {
  changes += 1;
  try {
    const answer = await ask(path, body);
    if (!answer.ok) {
      throw new Error(failed);
    }
  } finally {
    changes += 1;
    shown = "";
  }
  await load();
}

function report(error) {
  problem(error instanceof TypeError ? "kod host does not answer. It may have ended." : error.message);
}

function askRemove(person) {
  const dialog = $("ask");
  $("ask-title").textContent = `Remove ${person.name}?`;
  dialog.returnValue = "";
  dialog.onclose = () => {
    if (dialog.returnValue === "remove") {
      const { id, name } = person;
      change("remove", { id, name }, `${name} has already left.`).catch(report);
    }
  };
  dialog.showModal();
}

function changeRights() {
  const agents = document.querySelector("[name=agents]:checked").value;
  change("rights", { write: $("write").checked, agents }, "This could not be changed.").catch(report);
}

$("write").addEventListener("change", changeRights);
for (const choice of document.getElementsByName("agents")) {
  choice.addEventListener("change", changeRights);
}
$("copies").addEventListener("change", () => {
  change("copies", $("copies").checked, "This could not be changed.").catch(report);
});
$("show").addEventListener("click", () => {
  const hidden = $("link").type === "password";
  $("link").type = hidden ? "text" : "password";
  $("show").textContent = hidden ? "Hide" : "Show";
});
$("copy").addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText($("link").value);
    $("copy").textContent = "Copied";
    setTimeout(() => ($("copy").textContent = "Copy"), 2000);
  } catch {
    problem("The browser doesn't allow copying. Show the link and copy it yourself.");
  }
});

async function follow() {
  if (!document.hidden) {
    await load().catch(report);
  }
  setTimeout(follow, EVERY);
}
follow();
