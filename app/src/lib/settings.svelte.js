// The Settings form outlives its screen: switching screens must not drop unsaved edits.
let config = $state(); // undefined while loading, null once it failed
let stored = $state('');
// Undefined until first known; kept across visits so the switch and the key row open on the last answer.
let startup = $state();
let keySaved = $state();

export const settings = {
  get config() {
    return config;
  },
  set config(v) {
    config = v;
  },
  get stored() {
    return stored;
  },
  set stored(v) {
    stored = v;
  },
  get startup() {
    return startup;
  },
  set startup(v) {
    startup = v;
  },
  get keySaved() {
    return keySaved;
  },
  set keySaved(v) {
    keySaved = v;
  },
};

export const settingsDirty = () => !!config && JSON.stringify(config) !== stored;
