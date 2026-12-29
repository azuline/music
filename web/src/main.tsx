// The web app of Music: the library, in the browser.

import { createRoot } from "react-dom/client";
import { DialogHost, MenuHost, useIsPhone } from "./common";
import { Desktop } from "./desktop";
import { Phone } from "./phone";
import { useStatus } from "./store";
import { sync } from "./sync";

function App() {
  const phone = useIsPhone();
  const status = useStatus();
  if (!status.ready) {
    return (
      <div className="load">
        {status.connection === "offline" ? "The server cannot be reached. Trying again." : "Loading the library"}
      </div>
    );
  }
  return (
    <>
      {phone ? <Phone /> : <Desktop />}
      <MenuHost />
      <DialogHost />
    </>
  );
}

void sync.start();
createRoot(document.getElementById("root") as HTMLElement).render(<App />);
