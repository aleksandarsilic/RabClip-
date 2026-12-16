"use client";

import { useEffect, useState } from "react";
import { useLocale, useTranslations } from "next-intl";
import Link from "next/link";
import Image from "next/image";
import {
  ArrowRight,
  ArrowUpRight,
  Check,
  ExternalLink,
  Github,
  Menu,
  Upload,
  X,
} from "lucide-react";

import { Announcements } from "@/components/announcements";
import { ComingSoonTag } from "@/components/billing/upgrade-prompt";
import { FaqSection } from "@/components/landing/faq-section";
import { DynamicEditsSection } from "@/components/landing/dynamic-edits-section";
import { EditorSection } from "@/components/landing/editor-section";
import { FeatureBento } from "@/components/landing/feature-bento";
import { HeroStage, SourceStickers } from "@/components/landing/hero-stage";
import { LiveClippingSection } from "@/components/landing/live-clipping-section";
import { ProductFilm } from "@/components/landing/product-film";
import { PublishSection } from "@/components/landing/publish-section";
import { Reveal, SectionHeading } from "@/components/landing/reveal";
import { CreatorOfferBanner } from "@/components/marketing/creator-offer-banner";
import { SaleBand, SaleNote, SalePill } from "@/components/marketing/sale";
import { SiteFooter } from "@/components/marketing/site-footer";
import { SocialProviderIcon } from "@/components/social-provider-icon";
import { Button } from "@/components/ui/button";
import { VIDEO_SOURCE_LABELS, VideoSourceIcon } from "@/components/video-source-icon";
import { catalogKey } from "@/i18n/config";
import { isLandingOnlyModeEnabled } from "@/lib/app-flags";
import { monetizationEnabled } from "@/lib/monetization";
import {
  SELF_HOSTING_GUIDE_HREF,
  getMarketingLink,
  type MarketingLink,
} from "@/lib/marketing-links";
import { contentLangAttr } from "@/lib/localized-guides";
import { APP_STORE_URL, DISCORD_COMMUNITY_URL, GITHUB_URL, HOSTED_APP_URL, PRODUCT_HUNT_BADGE_URL, PRODUCT_HUNT_URL, SOURCE_LICENSE_URL } from "@/lib/site";
import { cn } from "@/lib/utils";

const NAV_LINKS = [
  { href: "#features", key: "features" },
  { href: "#editor", key: "editor" },
  { href: "#publish", key: "publishing" },
  { href: "#open-source", key: "openSource" },
  { href: "/examples", key: "examples" },
  { href: "/faq", key: "faq" },
  { href: "/blog", key: "blog" },
  { href: "/affiliate", key: "affiliate" },
] as const;

// Featured on the landing page; the footer links every marketing page.
const SEO_RESOURCES = [
  "/blog/podcast-to-shorts",
  "/blog/find-best-moments-in-video",
  "/ai-video-clipper",
  "/youtube-shorts-clipper",
  "/open-source-video-clipper",
  "/blog/twitch-vod-to-shorts",
].map((href) => getMarketingLink(href)).filter((link): link is MarketingLink => Boolean(link));

function PrimaryCta({ authEnabled, label, hostedLabel, className }: {
  authEnabled: boolean;
  label: string;
  hostedLabel: string;
  className?: string;
}) {
  return authEnabled ? (
    <Button asChild size="lg" className={cn("h-12 rounded-full px-7 text-sm", className)}>
      <Link href="/sign-up">
        {label}
        <ArrowRight className="size-4" />
      </Link>
    </Button>
  ) : (
    <Button asChild size="lg" className={cn("h-12 rounded-full px-7 text-sm", className)}>
      <a href={HOSTED_APP_URL} target="_blank" rel="noopener noreferrer">
        {hostedLabel}
        <ExternalLink className="size-4" />
      </a>
    </Button>
  );
}

export default function LandingPage() {
  const locale = useLocale();
  const t = useTranslations("marketing");
  const [scrolled, setScrolled] = useState(false);
  const [mobileNavOpen, setMobileNavOpen] = useState(false);
  const authEnabled = !isLandingOnlyModeEnabled;

  useEffect(() => {
    const handleScroll = () => setScrolled(window.scrollY > 24);
    handleScroll();
    window.addEventListener("scroll", handleScroll, { passive: true });
    return () => window.removeEventListener("scroll", handleScroll);
  }, []);

  return (
    <div className="min-h-screen bg-background text-foreground">
      {authEnabled && monetizationEnabled && <CreatorOfferBanner />}

      {/* ─── NAV ─── */}
      <header className="fixed inset-x-0 top-0 z-50 px-3 pt-3">
        <nav
          className={cn(
            "mx-auto flex h-14 max-w-6xl items-center justify-between rounded-full border pl-4 pr-2 transition-all duration-300",
            scrolled || mobileNavOpen
              ? "border-border bg-background/80 shadow-[0_8px_30px_-12px_oklch(0.2_0.01_50/0.25)] backdrop-blur-xl"
              : "border-transparent bg-transparent",
          )}
        >
          <Link href="/" className="flex items-center gap-2">
            <Image src="/logo.png" alt="RabClip" width={24} height={24} className="rounded-md dark:invert" />
            <span className="font-display text-[17px] font-bold tracking-tight">RabClip</span>
          </Link>

          <div className="hidden items-center gap-1 xl:flex">
            {NAV_LINKS.map(({ href, key }) => {
              const className =
                "whitespace-nowrap rounded-full px-3 py-1.5 text-sm text-muted-foreground transition-colors hover:bg-muted hover:text-foreground";
              return href.startsWith("#") ? (
                <a key={key} href={href} className={className}>{t(`nav.${key}`)}</a>
              ) : (
                <Link key={key} href={href} className={className}>{t(`nav.${key}`)}</Link>
              );
            })}
          </div>

          <div className="hidden items-center gap-1 xl:flex">
            {authEnabled ? (
              <>
                <Button asChild variant="ghost" size="sm" className="rounded-full">
                  <Link href="/sign-in">{t("nav.signIn")}</Link>
                </Button>
                <Button asChild size="sm" className="rounded-full px-4">
                  <Link href="/sign-up">{t("nav.getStarted")}</Link>
                </Button>
              </>
            ) : (
              <Button asChild size="sm" className="rounded-full px-4">
                <a href={HOSTED_APP_URL} target="_blank" rel="noopener noreferrer">
                  {t("nav.openHosted")}
                  <ExternalLink className="size-3.5" />
                </a>
              </Button>
            )}
          </div>

          <Button
            variant="ghost"
            size="icon"
            onClick={() => setMobileNavOpen((open) => !open)}
            className="rounded-full xl:hidden"
            aria-label={t("nav.toggleMenu")}
            aria-expanded={mobileNavOpen}
          >
            {mobileNavOpen ? <X className="size-5" /> : <Menu className="size-5" />}
          </Button>
        </nav>

        {mobileNavOpen && (
          <div className="animate-rise mx-auto mt-2 max-w-6xl rounded-3xl border bg-background/95 p-3 shadow-lg backdrop-blur-xl xl:hidden">
            {NAV_LINKS.map(({ href, key }) => {
              const className =
                "block rounded-2xl px-4 py-3 text-sm text-muted-foreground transition-colors hover:bg-muted hover:text-foreground";
              return href.startsWith("#") ? (
                <a key={key} href={href} onClick={() => setMobileNavOpen(false)} className={className}>{t(`nav.${key}`)}</a>
              ) : (
                <Link key={key} href={href} onClick={() => setMobileNavOpen(false)} className={className}>{t(`nav.${key}`)}</Link>
              );
            })}
            <div className="mt-2 grid grid-cols-2 gap-2 border-t pt-3">
              {authEnabled ? (
                <>
                  <Button asChild variant="outline" className="rounded-full">
                    <Link href="/sign-in" onClick={() => setMobileNavOpen(false)}>{t("nav.signIn")}</Link>
                  </Button>
                  <Button asChild className="rounded-full">
                    <Link href="/sign-up" onClick={() => setMobileNavOpen(false)}>{t("nav.getStarted")}</Link>
                  </Button>
                </>
              ) : (
                <Button asChild className="col-span-2 rounded-full">
                  <a href={HOSTED_APP_URL} target="_blank" rel="noopener noreferrer">
                    {t("nav.openHosted")}
                    <ExternalLink className="size-3.5" />
                  </a>
                </Button>
              )}
            </div>
          </div>
        )}
      </header>

      {/* ─── HERO ─── */}
      <section className="relative overflow-hidden pb-20 pt-32 md:pb-28 md:pt-40">
        <div
          aria-hidden
          className="pointer-events-none absolute inset-0 opacity-[0.035] [background-image:radial-gradient(circle_at_1px_1px,currentColor_1px,transparent_0)] [background-size:28px_28px] [mask-image:linear-gradient(to_bottom,black,transparent_70%)]"
        />

        <div className="relative mx-auto max-w-6xl px-6">
          <div className="mx-auto max-w-4xl text-center">
            <div
              className="mb-8 flex flex-col items-center gap-2"
              style={{ animation: "landing-fade-in-up 0.7s ease-out both" }}
            >
              {monetizationEnabled && <SalePill />}
              <Announcements landing />
            </div>

            <div style={{ animation: "landing-fade-in-up 0.7s ease-out 0.04s both" }}>
              <SourceStickers className="mb-8" />
            </div>

            <h1
              className="font-display text-[2.75rem] font-bold leading-[0.98] tracking-[-0.035em] text-balance sm:text-6xl lg:text-[5.5rem]"
              style={{ animation: "landing-fade-in-up 0.7s ease-out 0.08s both" }}
            >
              {t("hero.titleLine1")}
              <br />
              <span className="text-muted-foreground/70">{t("hero.titleLine2")}</span>
            </h1>

            <p
              className="mx-auto mt-7 max-w-2xl text-base leading-relaxed text-muted-foreground text-pretty sm:text-lg"
              style={{ animation: "landing-fade-in-up 0.7s ease-out 0.16s both" }}
            >
              {t("hero.body")}
            </p>

            <div
              className="mt-9 flex flex-wrap items-center justify-center gap-3"
              style={{ animation: "landing-fade-in-up 0.7s ease-out 0.24s both" }}
            >
              <PrimaryCta authEnabled={authEnabled} label={t("hero.startClipping")} hostedLabel={t("hero.useHosted")} />
              <Button asChild variant="outline" size="lg" className="h-12 rounded-full bg-background px-7 text-sm">
                <a href={GITHUB_URL} target="_blank" rel="noopener noreferrer">
                  <Github className="size-4" />
                  {t("hero.viewSource")}
                </a>
              </Button>
            </div>
            <p
              className="mt-4 text-xs text-muted-foreground"
              style={{ animation: "landing-fade-in-up 0.7s ease-out 0.3s both" }}
            >
              {t("hero.badge")}
            </p>
          </div>

          <div className="mt-16 md:mt-20" style={{ animation: "landing-fade-in-up 0.9s ease-out 0.35s both" }}>
            <HeroStage />
          </div>

          {/* Where clips come from and where they go */}
          <Reveal className="mx-auto mt-12 flex max-w-5xl flex-col items-center justify-center gap-x-8 gap-y-4 text-sm text-muted-foreground lg:flex-row">
            <div className="flex flex-wrap items-center justify-center gap-x-5 gap-y-2">
              <span>{t("hero.sources.label")}</span>
              {(["youtube", "twitch", "kick"] as const).map((source) => (
                <span key={source} className="flex items-center gap-1.5 text-foreground/80">
                  <VideoSourceIcon source={source} className="size-4" aria-hidden />
                  {VIDEO_SOURCE_LABELS[source]}
                </span>
              ))}
              <span className="flex items-center gap-1.5 text-foreground/80">
                <Upload className="size-4" />
                {t("hero.sources.upload")}
              </span>
            </div>
            <span className="hidden h-5 w-px bg-border lg:block" />
            <div className="flex flex-wrap items-center justify-center gap-x-5 gap-y-2">
              <span>{t("hero.publishTo")}</span>
              {(["youtube", "tiktok"] as const).map((provider) => (
                <span key={provider} className="flex items-center gap-1.5 text-foreground/80">
                  <SocialProviderIcon provider={provider} className="size-4" />
                  {t(`publish.platforms.${provider}`)}
                </span>
              ))}
              <span className="flex flex-wrap items-center gap-1.5 opacity-60">
                <SocialProviderIcon provider="instagram" className="size-4" />
                {t("publish.platforms.instagramShort")}
                <ComingSoonTag />
              </span>
            </div>
          </Reveal>
        </div>
      </section>

      {/* ─── SALE (only while one runs) ─── */}
      {monetizationEnabled && (
        <>
          <SaleBand />
          <SaleNote />
        </>
      )}

      {/* ─── HOW IT WORKS ─── */}
      <section id="how-it-works" className="scroll-mt-24 border-y bg-canvas py-24 md:py-32">
        <div className="mx-auto max-w-6xl px-6">
          <SectionHeading eyebrow={t("steps.eyebrow")} title={t("steps.title")} align="left" />
          <Reveal className="mt-14">
            <ProductFilm />
          </Reveal>
        </div>
      </section>

      <FeatureBento />

      <DynamicEditsSection />

      <EditorSection />

      <LiveClippingSection />

      <PublishSection />

      <FaqSection />

      {/* ─── COMMUNITY ─── */}
      <section id="community" aria-labelledby="community-title" className="relative scroll-mt-24 overflow-hidden border-t py-24 md:py-32">
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-x-0 top-0 h-[34rem] bg-[radial-gradient(currentColor_1px,transparent_1.5px)] bg-[size:22px_22px] text-foreground/[0.13] [mask-image:radial-gradient(ellipse_55%_60%_at_50%_28%,black,transparent)]"
        />
        <div className="relative mx-auto max-w-6xl px-6">
          <Reveal className="flex flex-col items-center text-center">
            <div className="relative">
              <div aria-hidden="true" className="absolute inset-0 -z-10 scale-150 rounded-full bg-[#5865f2]/20 blur-2xl" />
              <div className="flex size-20 items-center justify-center rounded-[22px] border bg-background shadow-[0_18px_40px_-18px_rgba(88,101,242,0.6)]">
                <Image src="/discord-mark.svg" alt="" width={42} height={31} className="h-auto" />
              </div>
            </div>
            <p className="mt-8 text-sm font-medium text-muted-foreground">{t("community.eyebrow")}</p>
            <h2
              id="community-title"
              className="mt-3 max-w-3xl font-display text-[2.6rem] font-bold leading-[0.98] tracking-[-0.035em] text-balance sm:text-6xl lg:text-7xl"
            >
              {t("community.title")}
            </h2>
            <p className="mt-6 max-w-xl text-base leading-relaxed text-muted-foreground sm:text-lg">{t("community.body")}</p>
            <Button asChild size="lg" className="mt-9 h-12 rounded-full bg-[#5865f2] px-7 text-[15px] text-white shadow-[0_10px_30px_-10px_rgba(88,101,242,0.8)] hover:bg-[#4752c4]">
              <a href={DISCORD_COMMUNITY_URL} target="_blank" rel="noopener noreferrer">
                {t("community.join")}
                <ArrowUpRight aria-hidden="true" className="size-4" />
              </a>
            </Button>
          </Reveal>

          <Reveal delay={0.08}>
            <ol className="mx-auto mt-20 grid max-w-5xl border-t sm:grid-cols-3">
              {[
                { key: "showcase", channel: "showcase" },
                { key: "tips", channel: "creator-tips" },
                { key: "ideas", channel: "feature-requests" },
              ].map(({ key, channel }, index) => (
                <li key={key} className="border-b py-6 sm:border-b-0 sm:px-8 sm:py-8 sm:first:pl-0 sm:[&:not(:first-child)]:border-l">
                  <div className="flex items-center justify-between font-mono text-xs">
                    <span className="text-[#4752c4] dark:text-[#a5adff]">#{channel}</span>
                    <span aria-hidden="true" className="text-muted-foreground/70">0{index + 1}</span>
                  </div>
                  <p className="mt-4 font-display text-xl font-bold leading-snug tracking-tight">{t(`community.activities.${key}`)}</p>
                </li>
              ))}
            </ol>
          </Reveal>
        </div>
      </section>

      {/* ─── SELF-HOSTING ─── */}
      <section id="open-source" className="scroll-mt-24 border-y bg-canvas py-24 md:py-32">
        <div className="mx-auto grid max-w-6xl items-center gap-12 px-6 lg:grid-cols-2 lg:gap-16">
          <div>
            <SectionHeading eyebrow={t("openSource.badge")} title={t("openSource.title")} body={t("openSource.body")} align="left" />
            <Reveal delay={0.05}>
              <ul className="mt-8 space-y-3 text-sm">
                {(["license", "docker", "models"] as const).map((fact) => (
                  <li key={fact} className="flex items-start gap-3">
                    <Check className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
                    {fact === "license" ? (
                      <a href={SOURCE_LICENSE_URL} className="underline underline-offset-4">{t("openSource.facts.license")}</a>
                    ) : t(`openSource.facts.${fact}`)}
                  </li>
                ))}
              </ul>
              <div className="mt-9 flex flex-wrap gap-3">
                <Button asChild className="rounded-full">
                  <a href={GITHUB_URL} target="_blank" rel="noopener noreferrer">
                    <Github className="size-4" />
                    {t("pricing.selfHost.cta")}
                  </a>
                </Button>
                <Button asChild variant="outline" className="rounded-full bg-background">
                  <Link href={SELF_HOSTING_GUIDE_HREF}>{t(`links.${catalogKey(SELF_HOSTING_GUIDE_HREF)}.label`)}</Link>
                </Button>
              </div>
            </Reveal>
          </div>

          <Reveal delay={0.1} className="min-w-0">
            <div className="dark overflow-hidden rounded-[22px] border bg-background text-foreground shadow-2xl">
              <div className="flex items-center gap-1.5 border-b px-4 py-3">
                {[0, 1, 2].map((dot) => (
                  <span key={dot} className="size-2.5 rounded-full bg-foreground/20" />
                ))}
                <span className="ml-3 font-mono text-[11px] text-muted-foreground">{t("openSource.commandLabel")}</span>
              </div>
              <pre className="overflow-x-auto p-6 font-mono text-[13px] leading-8">
                <code>
                  <span className="text-muted-foreground">$ </span>git clone https://github.com/FujiwaraChoki/rabclip{"\n"}
                  <span className="text-muted-foreground">$ </span>cd rabclip && cp .env.example .env{"\n"}
                  <span className="text-muted-foreground">{t("openSource.comment")}</span>{"\n"}
                  <span className="text-muted-foreground">$ </span>docker compose up -d --build{"\n"}
                  <span className="text-emerald-400">✓</span> <span className="text-muted-foreground">{t("openSource.ready")}</span>
                </code>
              </pre>
            </div>
          </Reveal>
        </div>
      </section>

      {/* ─── GUIDES ─── */}
      <section id="guides" className="scroll-mt-24 py-24 md:py-32">
        <div className="mx-auto max-w-6xl px-6">
          <div className="flex flex-col justify-between gap-6 md:flex-row md:items-end">
            <SectionHeading eyebrow={t("guides.eyebrow")} title={t("guides.title")} body={t("guides.body")} align="left" />
          </div>
          <div className="mt-12 grid border-t md:grid-cols-2 md:gap-x-12">
            {SEO_RESOURCES.map((resource, index) => (
              <Reveal key={resource.href} delay={(index % 2) * 0.06}>
                <Link
                  href={resource.href}
                  lang={contentLangAttr(resource.languages, locale)}
                  className="group flex items-start justify-between gap-6 border-b py-6 transition-colors"
                >
                  <span>
                    <span className="text-sm text-muted-foreground">
                      {t(`links.${catalogKey(resource.href)}.eyebrow`)}
                    </span>
                    <span className="mt-2 block text-lg font-semibold tracking-tight underline-offset-4 group-hover:underline">
                      {t(`links.${catalogKey(resource.href)}.title`)}
                    </span>
                    <span className="mt-1.5 block text-sm leading-relaxed text-muted-foreground">
                      {t(`links.${catalogKey(resource.href)}.description`)}
                    </span>
                  </span>
                  <span className="mt-1 flex size-9 shrink-0 items-center justify-center rounded-full border transition-colors group-hover:bg-foreground group-hover:text-background">
                    <ArrowUpRight className="size-4" />
                  </span>
                </Link>
              </Reveal>
            ))}
          </div>
        </div>
      </section>

      {/* ─── FINAL CTA ─── */}
      <section className="px-3 pb-24 md:pb-32">
        <Reveal>
          <div className="dark relative mx-auto max-w-6xl overflow-hidden rounded-[36px] bg-background px-6 py-20 text-center text-foreground md:py-28">
            <div
              aria-hidden
              className="pointer-events-none absolute inset-0 opacity-[0.07] [background-image:radial-gradient(circle_at_1px_1px,currentColor_1px,transparent_0)] [background-size:28px_28px] [mask-image:radial-gradient(ellipse_at_center,black,transparent_70%)]"
            />
            <div className="relative">
              <h2 className="mx-auto max-w-3xl font-display text-4xl font-bold leading-[1.02] tracking-[-0.03em] text-balance sm:text-6xl">
                {t("cta.title")}
              </h2>
              <p className="mx-auto mt-6 max-w-xl text-base leading-relaxed text-muted-foreground">{t("cta.body")}</p>
              <div className="mt-10 flex flex-wrap items-center justify-center gap-3">
                <PrimaryCta authEnabled={authEnabled} label={t("hero.startClipping")} hostedLabel={t("hero.useHosted")} />
                <a
                  href={APP_STORE_URL}
                  target="_blank"
                  rel="noopener noreferrer"
                  aria-label={t("hero.appStoreAria")}
                  className="flex items-center"
                >
                  <Image src="/app-store-badge.svg" alt={t("hero.appStoreAlt")} width={135} height={40} className="h-12 w-auto" />
                </a>
              </div>
              <a href={PRODUCT_HUNT_URL} target="_blank" rel="noopener noreferrer" className="mt-10 inline-block opacity-80 transition-opacity hover:opacity-100">
                {/* eslint-disable-next-line @next/next/no-img-element */}
                <img src={PRODUCT_HUNT_BADGE_URL} alt={t("hero.productHuntAlt")} width={200} height={43} />
              </a>
            </div>
          </div>
        </Reveal>
      </section>

      <SiteFooter />
    </div>
  );
}
