const main = document.querySelector('main');
const login = document.querySelector('#login');
const otp = document.querySelector('#otp');
const release = document.querySelector('#release');
const message = document.querySelector('#message');
let token;

async function request(path, body) {
  const response = await fetch(path, body === undefined ? {} : {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Ferry-Request': '1' },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    const error = await response.json().catch(() => ({}));
    throw new Error(error.error || main.dataset.failed);
  }
  return response.json();
}

function checkbox(text, value) {
  const label = document.createElement('label');
  const input = document.createElement('input');
  input.type = 'checkbox';
  if (value !== undefined) {
    input.name = 'resume';
    input.value = value;
  }
  label.append(input, document.createTextNode(text));
  return { label, input };
}

function group(item) {
  const title = `${item.label} (${new Intl.NumberFormat(document.documentElement.lang).format(item.count)})`;
  if (!item.entries.length) return checkbox(title, item.id).label;

  const fieldset = document.createElement('fieldset');
  const legend = document.createElement('legend');
  legend.textContent = title;
  const all = checkbox(main.dataset.selectAll);
  fieldset.append(legend, all.label);
  const entries = item.entries.map(entry => checkbox(entry.label, entry.id));
  all.input.addEventListener('change', () => {
    for (const { input } of entries) input.checked = all.input.checked;
  });
  const updateGroup = () => {
    const selected = entries.filter(({ input }) => input.checked).length;
    all.input.checked = selected === entries.length;
    all.input.indeterminate = selected > 0 && selected < entries.length;
  };
  for (const { label, input } of entries) {
    input.addEventListener('change', updateGroup);
    fieldset.append(label);
  }
  return fieldset;
}

async function showChoices() {
  const { work } = await request('/api/restore');
  const choices = document.querySelector('#work');
  choices.replaceChildren(...work.map(group));
  document.querySelector('#empty-work').hidden = work.length !== 0;
  login.hidden = otp.hidden = true;
  release.hidden = false;
}

function submit(form, action) {
  form.addEventListener('submit', async event => {
    event.preventDefault();
    const button = form.querySelector('button');
    button.disabled = true;
    message.textContent = '';
    try {
      await action(new FormData(form));
    } catch (error) {
      message.textContent = error.message;
    } finally {
      button.disabled = false;
    }
  });
}

submit(login, async data => {
  const response = await request('/api/restore/login', Object.fromEntries(data));
  login.reset();
  if (response.otp_required) {
    token = response.otp_token;
    login.hidden = true;
    otp.hidden = false;
    otp.elements.code.focus();
    return;
  }
  await showChoices();
});
submit(otp, async data => {
  await request('/api/restore/otp', {
    token, code: data.get('code'), use_recovery: data.has('use_recovery'),
  });
  token = undefined;
  otp.reset();
  await showChoices();
});
submit(release, async data => {
  await request('/api/restore/release', {
    old_installation_off: data.has('confirmed'),
    resume: data.getAll('resume'),
  });
  release.hidden = true;
  message.textContent = main.dataset.restarting;
  const poll = setInterval(async () => {
    const response = await fetch('/api/ready').then(r => r.ok && r.json()).catch(() => false);
    if (response?.ready && !response.restoring && !response.restore_released) {
      clearInterval(poll);
      location.replace('/');
    }
  }, 2000);
});

showChoices().catch(() => {});
