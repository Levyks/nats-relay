// Apart from the page, so that the page needs no inline script.
import init from "/{js}";

init({ module_or_path: "/{wasm}" }).catch((error) => {
  console.error(error);
  document.getElementById("sagui-root").textContent = "Relay could not start. Reload the page.";
});
