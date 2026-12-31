(() => {
  const args = /*ACTION*/;
  const expected = /*EXPECTED*/;
  const fill = /*FILL*/;
  const select = /*SELECT*/;
  const execute = /*EXECUTE*/;
  const frameDocument = path => {
    let doc = document;
    for (const frameRef of path || []) {
      const frame = Array.from(doc.querySelectorAll('iframe,frame')).find(el => el.getAttribute('data-volteia-frame-ref') === frameRef);
      doc = frame?.contentDocument;
      if (!doc) return null;
    }
    return doc;
  };
  const doc = frameDocument(expected?.framePath);
  const el = doc && Array.from(doc.querySelectorAll('[data-volteia-ref]')).find(candidate => candidate.getAttribute('data-volteia-ref') === args.reference);
  if (!el || !el.getClientRects().length || getComputedStyle(el).visibility === 'hidden' || el.disabled) return {error:'Element is no longer available. Read the page again.'};
  const labelled = el.getAttribute('aria-labelledby');
  const fromIds = labelled && labelled.split(/\s+/).map(id => doc.getElementById(id)?.innerText).filter(Boolean).join(' ');
  const label = (el.getAttribute('aria-label') || fromIds || el.labels?.[0]?.innerText || el.innerText || el.placeholder || el.alt || el.name || el.type || '').replace(/\s+/g, ' ').trim().slice(0,180);
  const role = el.getAttribute('role') || (el.matches('a[href]') ? 'link' : el.matches('button,[type="button"],[type="submit"],[type="reset"]') ? 'button' : el.matches('select') ? 'combobox' : el.matches('textarea,input') ? (/checkbox|radio/i.test(el.type) ? el.type : 'textbox') : el.tagName.toLowerCase());
  const destination = el.tagName === 'A' ? el.href : null;
  if (!expected || expected.label !== label || expected.role !== role || expected.destination !== destination) return {error:'The control changed since the page was read. Read it again.'};
  const context = [label, el.name, el.id, el.autocomplete, el.type].join(' ');
  const sensitive = /pass(word|code)|otp|one.time|credit|\bcc-|card.number|cvv|cvc|ssn|secret|token|payment|purchase|checkout|\bbuy\b|\bpay\b|delete|transfer|withdraw|upload|\bsend\b/i;
  if (sensitive.test(context) || /password|file|hidden/i.test(el.type || '') || el.hasAttribute('download')) return {error:'Sensitive or consequential control. Complete this step yourself.'};
  if (el.form?.querySelector('input[type=password],input[type=file],input[autocomplete^="cc-"]')) return {error:'This form contains sensitive fields. Complete it yourself.'};
  if (select && (!(el instanceof HTMLSelectElement) || !Array.from(el.options).some(option => option.value === args.value && !option.disabled))) return {error:'This option is not available.'};
  if (!execute) return {label,role,destination,framePath:expected.framePath || []};
  if (fill) {
    if (!((el instanceof HTMLInputElement && ['text','search','email','url','tel'].includes(el.type)) || el instanceof HTMLTextAreaElement) || el.readOnly) return {error:'This is not an editable, non-sensitive text field.'};
    const prototype = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(prototype,'value').set;
    el.focus(); setter.call(el,args.text); el.dispatchEvent(new Event('input',{bubbles:true})); el.dispatchEvent(new Event('change',{bubbles:true}));
    el.removeAttribute('data-volteia-ref');
    return {status:'field_filled',label};
  }
  if (select) {
    el.value = args.value; el.dispatchEvent(new Event('input',{bubbles:true})); el.dispatchEvent(new Event('change',{bubbles:true}));
    el.removeAttribute('data-volteia-ref');
    return {status:'option_selected',label,value:el.value};
  }
  if (el.tagName === 'A') { try { const url = new URL(el.href); if (!['http:','https:'].includes(url.protocol) || url.username || url.password) return {error:'Non-web link is blocked.'}; } catch { return {error:'Invalid link.'}; } }
  el.scrollIntoView({block:'center'}); el.removeAttribute('data-volteia-ref'); el.click();
  return {status:'click_dispatched',label,notice:'A click was dispatched. Read the page again or wait for the expected result.'};
})()
