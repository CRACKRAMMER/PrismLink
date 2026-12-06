try {
  var s = localStorage.getItem("color-scheme");
  var m = document.querySelector('meta[name="color-scheme"]');
  if (s === "dark" || s === "light") {
    if (m) m.content = s;
    document.documentElement.setAttribute("data-theme", s);
  } else {
    if (m) m.content = "light dark";
  }
  var l = localStorage.getItem("prismlink-locale");
  if (l === "zh-CN" || l === "en") {
    document.documentElement.lang = l;
  } else if (typeof navigator !== "undefined" && navigator.language) {
    document.documentElement.lang = navigator.language.toLowerCase().startsWith("zh") ? "zh-CN" : "en";
  }
} catch (e) {}
