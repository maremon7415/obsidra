const pick = document.getElementById("pick"), say = document.getElementById("say"), bar = document.getElementById("bar"), go = document.getElementById("go");
go.onclick = () => pick.click();
pick.onchange = async () => {
  const files = [...pick.files];
  if (!files.length) return;
  go.disabled = true;
  say.textContent = words.waiting;
  try {
    const asked = await fetch(up + "ask", { method: "POST", body: JSON.stringify(files.map(f => ({ name: f.name, size: f.size }))) });
    if (!asked.ok) throw asked.status == 403 ? words.no : words.refused;
    const ticket = await asked.text();
    bar.hidden = false;
    for (const [i, file] of files.entries()) {
      say.textContent = words.sending.replace("{name}", () => file.name);
      await new Promise((done, failed) => {
        const send = new XMLHttpRequest();
        send.open("POST", up + "put/" + ticket + "/" + i);
        send.upload.onprogress = e => bar.value = (i + e.loaded / Math.max(e.total, 1)) / files.length;
        send.onload = () => send.status == 200 ? done() : failed(words.partly);
        send.onerror = () => failed(words.lost);
        send.send(file);
      });
    }
    bar.value = 1;
    say.textContent = files.length == 1 ? words.sent : words.all;
  } catch (why) {
    say.textContent = typeof why == "string" ? why : words.gone;
  }
  go.disabled = false;
  pick.value = "";
};
