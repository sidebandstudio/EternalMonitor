// Served only by the local browser test harness.
export function invitation() { return {code:'', room:'', manual:true}; }
export async function exchange(sdp, {pass, ...login}, signal) {
  const response = await fetch('/offer', {
    method:'POST', headers:{'Content-Type':'application/json'},
    body:JSON.stringify({sdp, pass}), signal,
  });
  if (!response.ok) throw Object.assign(new Error(), {code:response.status === 503 ? 'crowded' : 'bad_request'});
  return {answer:await response.json(), login};
}
