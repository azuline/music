// The web app of Music: the library, in the browser.

import { createRoot } from "react-dom/client";
import { RouterProvider } from "react-aria-components";
import { useLocation } from "wouter";
import { useIsPhone } from "./common";
import { Desktop } from "./desktop";
import { Phone } from "./phone";
import { useStatus } from "./store";
import { sync } from "./sync";
import { MenuHost, QuestionHost } from "./ui";

function App() {
  const phone = useIsPhone();
  const status = useStatus();
  const [, navigate] = useLocation();
  if (!status.ready) {
    return (
      <p role="status" className="grid h-full place-items-center bg-page text-dim">
        {status.connection === "offline" ? "The server cannot be reached. Trying again." : "Loading the library"}
      </p>
    );
  }
  return (
    // The links of React Aria go through the router, rather than loading the page again.
    <RouterProvider navigate={(path) => navigate(path)}>
      {phone ? <Phone /> : <Desktop />}
      <MenuHost />
      <QuestionHost />
    </RouterProvider>
  );
}

void sync.start();
createRoot(document.getElementById("root") as HTMLElement).render(<App />);
