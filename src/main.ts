import { createApp } from "vue";
import App from "./App.vue";
import { reportError } from "./composables/useToast";
import { router } from "./router";
import { startEnglishUiTranslation } from "./utils/english-ui";
import "./styles.css";

const app = createApp(App);

app.config.errorHandler = (error, _instance, info) => {
  console.error(`[SF Novel Flow] Vue error: ${info}`, error);
  reportError(error, "Page error. Please try again later.");
};

router.onError((error) => {
  reportError(error, "Page switch failed. Please try again later.");
});

window.addEventListener("error", (event) => {
  if (event instanceof ErrorEvent && (event.error || event.message)) {
    reportError(event.error || event.message, "App error, please try again later");
  }
});

window.addEventListener("unhandledrejection", (event) => {
  event.preventDefault();
  reportError(event.reason, "Async operation failed, please try again later");
});

app.use(router).mount("#app");
void startEnglishUiTranslation();
