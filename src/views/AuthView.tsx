import { useCallback, useState } from "react";
import { LogIn, Mail, Lock, Eye, EyeOff, User, Music, Loader2 } from "lucide-react";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { GradientText } from "@/components/ui/GradientText";
import { cn } from "@/utils/cn";
import { Button } from "@/components/ui/Button";
import { toast } from "@/services/toast";
import { supabaseApi } from "@/services/supabaseApi";
import { useAuthStore } from "@/store/authStore";
import {
  isAuthenticatedOnline,
  isStoredSessionOffline,
  isSessionInvalid,
  isNoSession,
  isNotConfigured,
} from "@/types/auth";
import { useShallow } from "zustand/react/shallow";

function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}

const GOOGLE_SVG = (
  <svg viewBox="0 0 48 48" aria-hidden="true" className="h-5 w-5">
    <path fill="#EA4335" d="M24 9.5c3.54 0 6.71 1.22 9.21 3.6l6.85-6.85C35.9 2.38 30.47 0 24 0 14.62 0 6.51 5.38 2.56 13.22l7.98 6.19C12.43 13.72 17.74 9.5 24 9.5z" />
    <path fill="#4285F4" d="M46.98 24.55c0-1.57-.15-3.09-.38-4.55H24v9.02h12.94c-.58 2.96-2.25 5.48-4.72 7.18l7.62 5.91c4.45-4.1 7.14-10.15 7.14-17.56z" />
    <path fill="#FBBC05" d="M10.53 28.59A14.4 14.4 0 0 1 9.75 24c0-1.59.27-3.13.76-4.59l-7.98-6.2A23.9 23.9 0 0 1 0 24c0 3.88.93 7.55 2.56 10.78l7.97-6.19z" />
    <path fill="#34A853" d="M24 48c6.48 0 11.93-2.13 15.9-5.89l-7.62-5.91c-2.12 1.42-4.84 2.26-8.28 2.26-6.26 0-11.57-4.22-13.47-9.91l-7.98 6.19C6.51 43.62 14.62 48 24 48z" />
  </svg>
);

function PasswordField({
  label,
  placeholder,
  value,
  onChange,
  type,
  autoComplete,
  required,
}: {
  label: string;
  placeholder: string;
  value: string;
  onChange: (v: string) => void;
  type: string;
  autoComplete: string;
  required?: boolean;
}) {
  const [visible, setVisible] = useState(false);
  return (
    <div className="relative flex flex-col gap-1">
      <label className="text-xs text-fg-faint uppercase tracking-wider font-medium">{label}</label>
      <div className="relative">
        <input
          type={visible ? "text" : type}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder={placeholder}
          autoComplete={autoComplete}
          required={required}
          className="h-10 w-full rounded-xl bg-white/5 border border-white/10 pl-10 pr-9 text-sm text-fg placeholder:text-fg-faint focus:outline-none focus:border-accent focus:bg-white/10 transition-all"
        />
        <button
          type="button"
          onClick={() => setVisible((v) => !v)}
          aria-label={visible ? "Hide password" : "Show password"}
          className="absolute right-3 top-1/2 -translate-y-1/2 text-fg-faint hover:text-fg transition-colors"
        >
          {visible ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
        </button>
      </div>
    </div>
  );
}

export function AuthView() {
  const [mode, setMode] = useState<"login" | "signup">("signup");
  const [name, setName] = useState("");
  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [remember, setRemember] = useState(true);
  const [emailConfirmation, setEmailConfirmation] = useState(false);

  const { loading, error, signUp, signIn } = useAuthStore(
    useShallow((s) => ({ loading: s.loading, error: s.error, signUp: s.signUp, signIn: s.signIn })),
  );

  const { session_status } = useAuthStore(
    useShallow((s) => ({ session_status: s.session_status })),
  );

  const handleSubmit = useCallback(async (e: React.FormEvent) => {
    e.preventDefault();
    setEmailConfirmation(false);

    // Validate client-side before invoking Rust commands
    if (mode === "signup") {
      if (!name) {
        throw new Error("Enter your name to continue.");
      }
      if (!username) {
        throw new Error("Choose a username.");
      }
      if (!/^[a-z0-9_.]+$/.test(username)) {
        throw new Error("Username can only contain letters, numbers, dots and underscores.");
      }
      if (!email || !/\S+@\S+\.\S+/.test(email)) {
        throw new Error("Enter a valid email address.");
      }
      if (password.length < 8) {
        throw new Error("Use at least 8 characters.");
      }
      if (password !== confirmPassword) {
        throw new Error("Passwords do not match.");
      }

      await signUp(email, password, name);

      // signUp updates the store internally. Check if a session was established.
      const { session_status } = useAuthStore.getState();
      if (!isAuthenticatedOnline(session_status)) {
        // Email confirmation required: account created but no session yet.
        setEmailConfirmation(true);
      }
    } else {
      if (!email) {
        throw new Error("Enter your email or username.");
      }
      if (!password) {
        throw new Error("Enter your password.");
      }

      await signIn(email, password);
    }
  }, [mode, name, username, email, password, confirmPassword, signUp, signIn]);

  const canSubmit =
    email &&
    password &&
    (mode !== "signup" || (name && username && confirmPassword && password.length >= 8 && password === confirmPassword));

  const formTitle = mode === "signup" ? "Create your account" : "Log in";
  const formDesc =
    mode === "signup"
      ? "Start building your own music space."
      : "Welcome back. Log in to continue listening.";
  const submitLabel = mode === "signup" ? "Create account" : "Log in";

  return (
    <div className="lovable-auth auth-has-titlebar fixed inset-0 z-50 bg-black/90 backdrop-blur-[24px] flex items-center justify-center">
      <div className="relative w-full max-w-[1040px] min-h-[650px] max-h-[calc(100vh-56px)] rounded-[28px] overflow-hidden shadow-2xl glass-panel flex flex-col md:flex-row">
        {/* Brand side */}
        <section className="flex-1 md:flex-none md:w-[calc(1.02fr)] p-8 md:p-12 flex flex-col justify-between overflow-hidden relative">
          <div className="relative z-10 flex flex-col gap-8">
            <div className="flex items-center gap-3">
              <div className="flex h-10 w-10 items-center justify-center rounded-lg bg-accent/10 text-accent">
                <Music className="h-5 w-5" />
              </div>
              <div className="flex flex-col">
                <span className="text-[10px] tracking-wider uppercase text-fg-faint letter-spacing-wide">YOUR MUSIC. YOUR SPACE.</span>
                <GradientText className="text-[clamp(34px,4vw,52px)] font-bold leading-[1.06] tracking-tight">
                  Find your own frequency.
                </GradientText>
              </div>
            </div>
            <p className="text-sm leading-relaxed text-fg-dim max-w-[340px]">
              A home for the music you love. Build your library, discover artists and make every listening session yours.
            </p>
            <div className="mt-8 flex gap-2 h-11">
              {[1, 2, 3, 4].map((i) => (
                <div
                  key={i}
                  className="h-full w-[3px] rounded-full bg-gradient-to-b from-accent via-accent-pink to-accent-blue animate-pulse"
                  style={{ animationDelay: `${i * 0.2}s`, height: `var(--h${i})` }}
                />
              ))}
            </div>
          </div>
          <div className="relative z-10">
            <span className="text-[11px] tracking-wider text-fg-faint uppercase">NOCTANE DESKTOP · MADE FOR LISTENING</span>
          </div>
        </section>

        {/* Form side */}
        <section className="flex-1 p-8 md:p-16 flex flex-col justify-center bg-white/5">
          <div className="mx-auto max-w-[370px] w-full">
            <div className="mb-8">
              <h2 className="text-[27px] font-bold tracking-tight mb-2">{formTitle}</h2>
              <p className="text-sm text-fg-faint">{formDesc}</p>
            </div>

            {/* Switch tabs */}
            <div className="grid grid-cols-2 p-1 rounded-xl border border-white/10 bg-white/5 mb-8">
              <button
                type="button"
                onClick={() => setMode("signup")}
                className={cn(
                  "flex items-center justify-center rounded-lg h-10 text-sm font-medium transition-all duration-200",
                  mode === "signup"
                    ? "bg-accent/20 border border-accent/40 text-accent shadow-[inset_0_0_0_1px_rgba(190,171,255,.2)]"
                    : "text-fg-dim hover:bg-white/10 hover:text-fg",
                )}
              >
                Create account
              </button>
              <button
                type="button"
                onClick={() => setMode("login")}
                className={cn(
                  "flex items-center justify-center rounded-lg h-10 text-sm font-medium transition-all duration-200",
                  mode === "login"
                    ? "bg-accent/20 border border-accent/40 text-accent shadow-[inset_0_0_0_1px_rgba(190,171,255,.2)]"
                    : "text-fg-dim hover:bg-white/10 hover:text-fg",
                )}
              >
                Log in
              </button>
            </div>

            <form onSubmit={handleSubmit} className="space-y-5">
              {mode === "signup" && (
                <>
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-fg-faint uppercase tracking-wider font-medium">Your name</label>
                    <input
                      type="text"
                      value={name}
                      onChange={(e) => setName(e.target.value)}
                      placeholder="What should we call you?"
                      autoComplete="name"
                      className="h-[47px] w-full rounded-xl bg-white/5 border border-white/10 pl-4 pr-4 text-sm text-fg placeholder:text-fg-faint focus:outline-none focus:border-accent focus:bg-white/10 transition-all"
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-fg-faint uppercase tracking-wider font-medium">Username</label>
                    <input
                      type="text"
                      value={username}
                      onChange={(e) =>
                        setUsername(e.target.value.toLowerCase().replace(/[^a-z0-9_.]/g, ""))
                      }
                      placeholder="your_name"
                      autoComplete="username"
                      maxLength={20}
                      spellCheck={false}
                      className="h-[47px] w-full rounded-xl bg-white/5 border border-white/10 pl-4 pr-4 text-sm text-fg placeholder:text-fg-faint focus:outline-none focus:border-accent focus:bg-white/10 transition-all"
                    />
                    <p className="text-[11px] text-fg-faint">
                      Choose a unique username. Letters, numbers, dots and underscores.
                    </p>
                  </div>
                </>
              )}
              <div className="flex flex-col gap-1">
                <label className="text-[11px] text-fg-faint uppercase tracking-wider font-medium">
                  {mode === "signup" ? "Email address" : "Email or username"}
                </label>
                <input
                  type={mode === "signup" ? "email" : "text"}
                  value={email}
                  onChange={(e) => setEmail(e.target.value)}
                  placeholder={mode === "signup" ? "you@gmail.com" : "you@gmail.com or @username"}
                  autoComplete={mode === "signup" ? "email" : "username"}
                  className="h-[47px] w-full rounded-xl bg-white/5 border border-white/10 pl-4 pr-4 text-sm text-fg placeholder:text-fg-faint focus:outline-none focus:border-accent focus:bg-white/10 transition-all"
                />
              </div>
              <PasswordField
                label="Password"
                placeholder={mode === "signup" ? "At least 8 characters" : "Your password"}
                value={password}
                onChange={setPassword}
                type="password"
                autoComplete={mode === "signup" ? "new-password" : "current-password"}
              />
              {mode === "signup" && (
                <PasswordField
                  label="Confirm password"
                  placeholder="Enter your password again"
                  value={confirmPassword}
                  onChange={setConfirmPassword}
                  type="password"
                  autoComplete="new-password"
                />
              )}
              {mode === "login" && (
                <div className="flex items-center justify-between gap-3 text-[11px] mt-1">
                  <label className="flex items-center gap-2 cursor-pointer select-none">
                    <input
                      type="checkbox"
                      checked={remember}
                      onChange={(e) => setRemember(e.target.checked)}
                      className="w-4 h-4 rounded bg-white/5 border border-white/10 text-accent focus:ring-accent"
                    />
                    Remember me
                  </label>
                  <a
                    href="#"
                    onClick={(e) => {
                      e.preventDefault();
                      toast("Password reset will be available after account integration.", "info");
                    }}
                    className="text-fg-faint hover:text-accent transition-colors"
                  >
                    Forgot password?
                  </a>
                </div>
              )}
              {error && (
                <div className="text-sm text-danger">{errorMessage(error)}</div>
              )}
              {emailConfirmation && (
                <div className="text-sm text-fg-dim">
                  Account created. Please check your email to confirm your address before signing in.
                </div>
              )}
              <Button
                variant="primary"
                type="submit"
                disabled={loading || !canSubmit}
                className="w-full h-[48px] text-base font-bold shadow-[0_10px_28px_rgba(132,100,238,.25)] hover:scale-[1.005] active:scale-[0.995]"
              >
                {loading ? (
                  <>
                    <Loader2 className="h-4 w-4 animate-spin" />
                    <span className="ml-2">{mode === "signup" ? "Creating your space…" : "Logging in…"}</span>
                  </>
                ) : (
                  <>
                    {mode === "signup" ? <Mail className="h-4 w-4" /> : <LogIn className="h-4 w-4" />}
                    <span className="ml-2">{submitLabel}</span>
                  </>
                )}
              </Button>
            </form>

            <div className="mt-8 flex items-center gap-3 text-[10px] text-fg-faint uppercase tracking-wider">
              <span className="flex-1 border-t border-white/10" />
              <span>OR CONTINUE WITH</span>
              <span className="flex-1 border-t border-white/10" />
            </div>

            <button
              type="button"
              onClick={() => {
                toast("Google sign-in is not connected yet.", "info");
              }}
              disabled
              className="w-full h-11 flex items-center justify-center gap-2 rounded-xl border border-white/10 bg-white/5 text-fg-dim hover:bg-white/10 hover:text-fg transition-all disabled:opacity-60 disabled:cursor-not-allowed"
            >
              {GOOGLE_SVG}
              <span className="text-sm font-medium">Continue with Google</span>
            </button>

            <p className="mt-6 text-[11px] text-center text-fg-faint leading-relaxed">
              By creating an account, you agree to our <a href="#" className="text-accent hover:text-accent-strong underline">Terms of Service</a> and <a href="#" className="text-accent hover:text-accent-strong underline">Privacy Policy</a>.
            </p>

            <div className="mt-6 text-center text-xs text-fg-faint">
              Account credentials are stored in your operating system's credential manager. No passwords are saved locally.
            </div>
          </div>
        </section>
      </div>
    </div>
  );
}
