// Frames of its own, as writing assistants put in pages: by default they come and go while the page loads
// (Chrome drops other extensions' debuggers meanwhile); with ?keep in the page's URL one stays.
const add = () => {
  const f = document.createElement("iframe");
  f.src = chrome.runtime.getURL("panel.html");
  f.style.cssText = "position:fixed;right:0;bottom:0;width:40px;height:40px;border:0";
  document.documentElement.append(f);
  return f;
};
if (location.search.includes("keep")) add();
else {
  const a = add();
  setTimeout(() => a.remove(), 300);
  setTimeout(() => { const b = add(); setTimeout(() => b.remove(), 300); }, 400);
}
