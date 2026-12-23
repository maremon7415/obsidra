const pick = document.getElementById("pick"), say = document.getElementById("say"), bar = document.getElementById("bar"), go = document.getElementById("go");
go.onclick = () => pick.click();
pick.onchange = async () => {
  const files = [...pick.files];
  if (!files.length) return;
  go.disabled = true;
  say.textContent = "Waiting for a yes on the computer…";
  try {
    const asked = await fetch(up + "ask", { method: "POST", body: JSON.stringify(files.map(f => ({ name: f.name, size: f.size }))) });
    if (!asked.ok) throw asked.status == 403 ? "The computer said no." : "The files could not be offered.";
    const ticket = await asked.text();
    bar.hidden = false;
    for (const [i, file] of files.entries()) {
      say.textContent = `Sending ${file.name}`;
      await new Promise((done, failed) => {
        const send = new XMLHttpRequest();
        send.open("POST", up + "put/" + ticket + "/" + i);
        send.upload.onprogress = e => bar.value = (i + e.loaded / Math.max(e.total, 1)) / files.length;
        send.onload = () => send.status == 200 ? done() : failed("Not everything arrived. Try again.");
        send.onerror = () => failed("The connection was lost. Try again.");
        send.send(file);
      });
    }
    bar.value = 1;
    say.textContent = files.length == 1 ? "Sent." : "All files are sent.";
  } catch (why) {
    say.textContent = typeof why == "string" ? why : "The computer can't be reached any more.";
  }
  go.disabled = false;
  pick.value = "";
};
