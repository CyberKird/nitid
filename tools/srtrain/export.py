# net_<tag>.pt -> cnn.weights blob for RendererCnn.cs: int32 D, int32 M, then float4 constants per layer.
# layer 0: w[t*G+g] = W[4g..4g+3, 0, ty, tx] (t = ty*5+tx), then bias[G], alpha[G]
# middle:  w[(t*G+g)*D+c] = W[c, 4g..4g+3, ty, tx] (t = ty*3+tx), then bias[G], alpha[G]
# last:    w[(t*G+g)*4+k] = W[k, 4g..4g+3, ty, tx], then bias float4
import sys, struct, numpy as np, torch
sd = torch.load(sys.argv[1], map_location="cpu")
W0 = sd["first.weight"].numpy(); D = W0.shape[0]; G = D // 4
M = len([k for k in sd if k.startswith("mid.") and k.endswith(".weight")])
out = [struct.pack("<ii", D, M)]
def f4(a): out.append(np.ascontiguousarray(a, dtype="<f4").tobytes())
def grp(v): return np.asarray(v, np.float32).reshape(G, 4)
L = [W0[4 * g:4 * g + 4, 0, t // 5, t % 5] for t in range(25) for g in range(G)]
f4(np.stack(L)); f4(grp(sd["first.bias"])); f4(grp(sd["a0.weight"]))
for i in range(M):
    W = sd[f"mid.{i}.weight"].numpy()
    L = [W[c, 4 * g:4 * g + 4, t // 3, t % 3] for t in range(9) for g in range(G) for c in range(D)]
    f4(np.stack(L)); f4(grp(sd[f"mid.{i}.bias"])); f4(grp(sd[f"acts.{i}.weight"]))
W = sd["last.weight"].numpy()
L = [W[k, 4 * g:4 * g + 4, t // 3, t % 3] for t in range(9) for g in range(G) for k in range(4)]
f4(np.stack(L)); f4(sd["last.bias"].numpy().reshape(1, 4))
blob = b"".join(out)
open(sys.argv[2], "wb").write(blob)
print(f"D {D} M {M} bytes {len(blob)}")
