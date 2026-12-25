import { useEffect, useRef, useState } from "react";
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { emit, listen } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import { readTextFile } from "@tauri-apps/plugin-fs";
import { setWorkerUrl } from "maplibre-gl";
import workerUrl from "maplibre-gl/dist/maplibre-gl-worker.mjs?worker&url";
import type { FillLayerSpecification, LineLayerSpecification } from "maplibre-gl";
import "maplibre-gl/dist/maplibre-gl.css";
setWorkerUrl(workerUrl);
import proj4 from "proj4";
import type { FeatureCollection, Geometry } from "geojson";
import { logger } from "./utils/logger";
import { invoke } from "@tauri-apps/api/core";
import "./App.css";
import { TerrainPreview3D, TerrainGridData } from "./TerrainPreview3D";

// 変換元（日本国内の全19系: JGD2011 平面直角座標系 EPSG:6669〜6687）をproj4に登録
const JPR_ZONES: { epsg: string; label: string; lat0: number; lon0: number }[] = [
  { epsg: "EPSG:6669", label: "第1系（長崎・鹿児島（奄美除く））", lat0: 33, lon0: 129.5 },
  { epsg: "EPSG:6670", label: "第2系（福岡・佐賀・熊本・大分・宮崎・鹿児島）", lat0: 33, lon0: 131.0 },
  { epsg: "EPSG:6671", label: "第3系（山口・島根・広島）", lat0: 36, lon0: 132 + 10 / 60 },
  { epsg: "EPSG:6672", label: "第4系（香川・愛媛・徳島・高知）", lat0: 33, lon0: 133.5 },
  { epsg: "EPSG:6673", label: "第5系（兵庫・鳥取・岡山）", lat0: 36, lon0: 134 + 20 / 60 },
  { epsg: "EPSG:6674", label: "第6系（京都・大阪・福井・滋賀・三重・奈良・和歌山）", lat0: 36, lon0: 136.0 },
  { epsg: "EPSG:6675", label: "第7系（石川・富山・岐阜・愛知）", lat0: 36, lon0: 137 + 10 / 60 },
  { epsg: "EPSG:6676", label: "第8系（新潟・長野・山梨・静岡）", lat0: 36, lon0: 138.5 },
  { epsg: "EPSG:6677", label: "第9系（東京・福島・栃木・茨城・埼玉・千葉・群馬・神奈川）", lat0: 36, lon0: 139 + 50 / 60 },
  { epsg: "EPSG:6678", label: "第10系（青森・秋田・山形・岩手・宮城）", lat0: 40, lon0: 140 + 50 / 60 },
  { epsg: "EPSG:6679", label: "第11系（北海道西部：小樽・函館・室蘭等）", lat0: 44, lon0: 140.25 },
  { epsg: "EPSG:6680", label: "第12系（北海道中部：札幌・旭川・稚内等）", lat0: 44, lon0: 142.25 },
  { epsg: "EPSG:6681", label: "第13系（北海道東部：北見・帯広・釧路・根室等）", lat0: 44, lon0: 144.25 },
  { epsg: "EPSG:6682", label: "第14系（東京（小笠原諸島））", lat0: 26, lon0: 142.0 },
  { epsg: "EPSG:6683", label: "第15系（沖縄本島・周辺離島）", lat0: 26, lon0: 127.5 },
  { epsg: "EPSG:6684", label: "第16系（沖縄（宮古・八重山諸島））", lat0: 26, lon0: 124.0 },
  { epsg: "EPSG:6685", label: "第17系（沖縄（大東諸島））", lat0: 26, lon0: 131.0 },
  { epsg: "EPSG:6686", label: "第18系（東京（沖ノ鳥島））", lat0: 20, lon0: 136.0 },
  { epsg: "EPSG:6687", label: "第19系（東京（南鳥島））", lat0: 26, lon0: 154.0 },
];

proj4.defs(
  JPR_ZONES.map((z) => [
    z.epsg,
    `+proj=tmerc +lat_0=${z.lat0} +lon_0=${z.lon0} +k=0.9999 +x_0=0 +y_0=0 +ellps=GRS80 +towgs84=0,0,0,0,0,0,0 +units=m +no_defs`,
  ])
);

// タブの種類を型定義
type TabId = "building" | "rooftype" | "landuse" | "terrain";

// 処理ステップ（step2_done から quad_done と tri_done に排他分岐）
type StepStatus =
  | "idle"
  | "processing"
  | "step1_done"
  | "step2_done"
  | "quad_done" // 傾斜屋根ありルート（普通建物を四角形分割済み）
  | "tri_done" // 傾斜屋根なしルート（全建物を三角メッシュ分割済み）
  | "export_done";

type ExportFormat = "gml" | "ifc" | "dae" | "obj" | "dxf";
type RoofType = "gable" | "hip" | "shed" | "flat";

interface Tab {
  id: TabId;
  label: string;
}

interface SplitResult {
  futsuCount: number;
  kenrouCount: number;
  muhekishaCount: number;
  skippedCount: number;
  futsuPath: string;
  kenrouPath: string;
  muhekishaPath: string;
}

interface Point {
  x: number;
  y: number;
}
interface Quad {
  vertices: [Point, Point, Point, Point];
}
interface Triangle {
  vertices: [[number, number], [number, number], [number, number]];
}

export interface LandUseRule {
  name: string;       // GeoJSONの「用途地域」属性値と一致する名称
  enabled: boolean;   // 3D出力に含めるか（属性フィルタ）
  color: string;      // HEXカラーコード (#RRGGBB)
}

const DEFAULT_LAND_USE_RULES: LandUseRule[] = [
  { name: "第一種低層住居専用地域", enabled: true, color: "#00a650" },
  { name: "第二種低層住居専用地域", enabled: true, color: "#66cc66" },
  { name: "第一種中高層住居専用地域", enabled: true, color: "#99e600" },
  { name: "第二種中高層住居専用地域", enabled: true, color: "#ccff33" },
  { name: "第一種住居地域", enabled: true, color: "#ffff00" },
  { name: "第二種住居地域", enabled: true, color: "#ffcc00" },
  { name: "準住居地域", enabled: true, color: "#ff9900" },
  { name: "田園住居地域", enabled: true, color: "#99cc99" },
  { name: "近隣商業地域", enabled: true, color: "#ff99cc" },
  { name: "商業地域", enabled: true, color: "#ff3366" },
  { name: "準工業地域", enabled: true, color: "#cc99ff" },
  { name: "工業地域", enabled: true, color: "#66ccff" },
  { name: "工業専用地域", enabled: true, color: "#3366ff" },
];

const TABS: Tab[] = [
  { id: "building", label: "建物モデル" },
  { id: "rooftype", label: "屋根モデル" },
  { id: "landuse", label: "用途地域" },
  { id: "terrain", label: "地形モデル" },
];

const FORMAT_OPTIONS: {
  value: ExportFormat;
  label: string;
  ext: string;
  route: "quad" | "tri";
}[] = [
  { value: "gml", label: "CityGML (.gml) [傾斜屋根あり]", ext: "gml", route: "quad" },
  { value: "ifc", label: "IFC (.ifc) [傾斜屋根あり]", ext: "ifc", route: "quad" },
  { value: "dae", label: "COLLADA (.dae) [傾斜屋根あり]", ext: "dae", route: "quad" },
  { value: "obj", label: "Wavefront OBJ (.obj) [傾斜屋根なし]", ext: "obj", route: "tri" },
  { value: "dxf", label: "AutoCAD DXF (.dxf) [傾斜屋根なし]", ext: "dxf", route: "tri" },
];

const handleInit = async () => {
  await logger.createNew("[React] ログを初期化しました");
};

const handleAction = async () => {
  await logger.println("[React] ボタンクリック:", { user: "taro", count: 1 });
};

function extractFileName(filePath: string): string {
  return filePath.replace(/^.*[\\/]/, "");
}

// 1. メイン画面コンポーネント
function MainScreen() {
  const [fileName, setFileName] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<TabId>("building");
  const [convertedData, setConvertedData] = useState<FeatureCollection | null>(null);
  const [status, setStatus] = useState("待機中");
  const [stepStatus, setStepStatus] = useState<StepStatus>("idle");
  const [selectedFileName, setSelectedFileName] = useState<string | null>(null);
  const [selectedEpsg, setSelectedEpsg] = useState<string>("EPSG:6675");
  const [isEpsgMenuOpen, setIsEpsgMenuOpen] = useState<boolean>(false);
  const epsgDropdownRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const handleClickOutside = (e: MouseEvent) => {
      if (epsgDropdownRef.current && !epsgDropdownRef.current.contains(e.target as Node)) {
        setIsEpsgMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", handleClickOutside);
    return () => document.removeEventListener("mousedown", handleClickOutside);
  }, []);


  const [counts, setCounts] = useState<SplitResult | null>(null);
  const [isProcessing, setIsProcessing] = useState<boolean>(false);
  const [quads, setQuads] = useState<Quad[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [triangles, setTriangles] = useState<Triangle[]>([]);
  const [exportFormat, setExportFormat] = useState<ExportFormat>("dae");
  const [roofType, setRoofType] = useState<RoofType>("gable");
  const [roofSlopeRatio, setRoofSlopeRatio] = useState<number>(0.25); // デフォルト: 0.25 (約5寸勾配)
  const [enableLandUseColor, setEnableLandUseColor] = useState<boolean>(false);
  const [includeUnassignedLandUse, setIncludeUnassignedLandUse] = useState<boolean>(true);
  const [landUseRules, setLandUseRules] = useState<LandUseRule[]>(DEFAULT_LAND_USE_RULES);

  // どちらの分割ルートを通ったかを記録（再出力時の判定用）
  const [splitRoute, setSplitRoute] = useState<"quad" | "tri" | null>(null);

  // State定義（MainScreen内）
  const [terrainFilePath, setTerrainFilePath] = useState<string>("");
  const [includeTerrain, setIncludeTerrain] = useState<boolean>(true);
  const [terrainGridStep, setTerrainGridStep] = useState<number>(5.0);
  const [clipTerrainToBuildings, setClipTerrainToBuildings] = useState<boolean>(true);
  const [terrainColor, setTerrainColor] = useState<string>("#8c9e6e");
  const [terrainSummary, setTerrainSummary] = useState<{
    point_count: number;
    triangle_count: number;
    min_elevation: number;
    max_elevation: number;
  } | null>(null);
  const [isBuildingTerrain, setIsBuildingTerrain] = useState<boolean>(false);

  // State（MainScreen内）
  const [previewTerrain, setPreviewTerrain] = useState<TerrainGridData | null>(null);
  const [previewBuildingsStr, setPreviewBuildingsStr] = useState<string | null>(null);
  const [previewShowBuildings, setPreviewShowBuildings] = useState<boolean>(true);
  const [previewShowWireframe, setPreviewShowWireframe] = useState<boolean>(true);
  const [previewZScale, setPreviewZScale] = useState<number>(1.0);

  const [terrainExportFormat, setTerrainExportFormat] = useState<ExportFormat>("dae");
  const [isExportingTerrain, setIsExportingTerrain] = useState<boolean>(false);

  const transformCoordinates = (coords: any, sourceProj: string, targetProj: string): any => {
    if (typeof coords[0] === "number" && typeof coords[1] === "number") {
      const [lon, lat] = proj4(sourceProj, targetProj, [coords[0], coords[1]]);
      return coords.length > 2 ? [lon, lat, coords[2]] : [lon, lat];
    }
    return coords.map((coord: any) => transformCoordinates(coord, sourceProj, targetProj));
  };

  const convertGeoJsonToLatLon = (
    geojson: FeatureCollection,
    sourceEpsg: string
  ): FeatureCollection => {
    const targetEpsg = "EPSG:4326";
    const convertedFeatures = geojson.features.map((feature) => {
      if (!feature.geometry) return feature;
      const convertGeometry = (geometry: Geometry): Geometry => {
        if (geometry.type === "GeometryCollection") {
          return {
            ...geometry,
            geometries: geometry.geometries.map(convertGeometry),
          };
        }
        return {
          ...geometry,
          coordinates: transformCoordinates(geometry.coordinates, sourceEpsg, targetEpsg),
        } as Geometry;
      };
      return {
        ...feature,
        geometry: convertGeometry(feature.geometry),
      };
    });
    return {
      ...geojson,
      features: convertedFeatures,
    };
  };

  // ステップ1: GeoJSONファイルを選択して座標変換し、別画面で地図表示する
  const handleSelectMap = async (): Promise<boolean> => {
    try {
      await logger.println("[React]「ファイルを開く」 ボタンクリック:");

      const selectedPath = await open({
        multiple: false,
        title: "GeoJSONファイルを選択",
        filters: [{ name: "GeoJSON", extensions: ["geojson", "json"] }],
      });

      if (!selectedPath) {
        return false;
      }

      if (typeof selectedPath === "string") {
        setFileName(extractFileName(selectedPath));
      }

      // handleSelectMap 内（selectedPath が確定した直後に追加）
      await invoke<number>("clear_working_files");
      setCounts(null);
      setQuads([]);
      setTriangles([]);
      setSplitRoute(null);
      setTerrainSummary(null);
      setPreviewTerrain(null);
      setPreviewBuildingsStr(null);

      setSelectedFileName(selectedPath);
      setStatus("ファイル読み込み中...");

      const fileContent = await readTextFile(selectedPath);
      const geoJsonData = JSON.parse(fileContent);
      if (!geoJsonData || typeof geoJsonData !== "object" || !geoJsonData.type) {
        throw new Error("有効なGeoJSONフォーマットではありません。");
      }

      setStatus("座標を変換中...");
      const result = convertGeoJsonToLatLon(geoJsonData, selectedEpsg);
      setConvertedData(result);

      const existingWin = await WebviewWindow.getByLabel("map-window");
      if (existingWin) {
        await existingWin.close();
      }

      setStatus("別画面を開いています...");

      const webview = new WebviewWindow("map-window", {
        url: "/?view=map",
        title: `地図ビューア - ${selectedPath.split(/[\\/]/).pop()}`,
        width: 900,
        height: 700,
      });

      webview.once("tauri://created", async () => {
        const unlisten = await listen("map-window-ready", async () => {
          await emit("load-map-data", result);
          setStatus("別画面に地図データを表示しました");
          unlisten();
        });
      });

      webview.once("tauri://error", (e) => {
        console.error("ウインドウ作成エラー:", e);
        setStatus("別画面の作成に失敗しました");
      });

      return true;
    } catch (error) {
      console.error(error);
      setStatus(`エラー: ${error instanceof Error ? error.message : String(error)}`);
      return false;
    }
  };

  // ステップ2: 建築物標高ファイルを普通建物と堅ろう建物と無壁舎建物に分割する
  const handleSplit = async (): Promise<boolean> => {
    try {
      await logger.println("[React]「ファイルを分割」ボタンクリック:");

      if (!selectedFileName || typeof selectedFileName !== "string") return false;

      setIsProcessing(true);
      setStatus("Rustで建物種別ごとに分割中...");
      setCounts(null);

      const result = await invoke<SplitResult>("split_geojson", {
        filePath: selectedFileName,
      });

      setCounts(result);
      setStatus("建物種別の分割が完了しました！");
      return true;
    } catch (error) {
      setStatus(`エラー: ${String(error)}`);
      return false;
    } finally {
      setIsProcessing(false);
    }
  };

  // ステップ3A: 普通建物に傾斜屋根を掛けるために四角形に分割する
  const handlePolygonSplit = async (): Promise<boolean> => {
    try {
      await logger.println("[React]「四角形に分割」ボタンクリック:");

      setIsProcessing(true);
      setStatus("Rustで普通建物を四角形に分割中...");
      setError(null);

      const result = await invoke<Quad[]>("process_futsu_geojson");

      setQuads(result);
      setTriangles([]); // 排他ルートのため三角メッシュはクリア
      setSplitRoute("quad");
      // 出力形式がOBJ/DXFのままなら、デフォルトでCOLLADAに切り替える
      if (exportFormat === "obj" || exportFormat === "dxf") {
        setExportFormat("dae");
      }
      setStatus("普通建物の四角形分割が完了しました！");
      return true;
    } catch (error) {
      const errMsg = error instanceof Error ? error.message : String(error);
      setError(errMsg);
      setStatus(`エラー: ${errMsg}`);
      return false;
    } finally {
      setIsProcessing(false);
    }
  };

  // ステップ3B: 全ての建物を三角メッシュに分割する処理
  const handleTriangleMesh = async (): Promise<boolean> => {
    try {
      await logger.println("[React]「三角メッシュに分割」ボタンクリック:");

      setIsProcessing(true);
      setStatus("Rustで全建物を三角メッシュ分割中...");
      setError(null);

      const result = await invoke<Triangle[]>("process_triangle_mesh");

      setTriangles(result);
      setQuads([]); // 排他ルートのため四角形はクリア
      setSplitRoute("tri");
      // 出力形式がCityGML/IFC/COLLADAのままなら、デフォルトでOBJに切り替える
      if (exportFormat === "gml" || exportFormat === "ifc" || exportFormat === "dae") {
        setExportFormat("obj");
      }
      setStatus("全建物の三角メッシュ分割が完了しました！");
      return true;
    } catch (error) {
      const errMsg = error instanceof Error ? error.message : String(error);
      setError(errMsg);
      setStatus(`エラー: ${errMsg}`);
      return false;
    } finally {
      setIsProcessing(false);
    }
  };

  // ステップ4: 変換を実行してファイルを保存する
  const handleSaveFile = async (): Promise<boolean> => {
    try {
      await logger.println(`[React]「変換して保存」ボタンクリック (形式: ${exportFormat}):`);

      const selectedOption = FORMAT_OPTIONS.find((opt) => opt.value === exportFormat)!;

      // 選択形式と実行済み分割ルートの整合性チェック
      if (selectedOption.route === "quad" && splitRoute !== "quad") {
        setStatus(
          "エラー: CityGML / IFC / COLLADA を出力するには、先に「普通建物を四角形に分割」を実行してください。"
        );
        return false;
      }
      if (selectedOption.route === "tri" && splitRoute !== "tri") {
        setStatus(
          "エラー: OBJ / DXF を出力するには、先に「三角メッシュに分割」を実行してください。"
        );
        return false;
      }

      const baseName = fileName ? fileName.replace(/\.[^/.]+$/, "") : "output_model";

      const savePath = await save({
        title: "3Dモデルを保存",
        defaultPath: `${baseName}.${selectedOption.ext}`,
        filters: [{ name: selectedOption.label, extensions: [selectedOption.ext] }],
      });

      if (!savePath) {
        return false;
      }

      setIsProcessing(true);
      setStatus(`${selectedOption.label} に変換して保存中...`);

      const msg = await invoke<string>("export_3d_model", {
        savePath: savePath,
        format: exportFormat,
        epsg: selectedEpsg,
        roofType: roofType,
        roofSlopeRatio: roofSlopeRatio,
        enableLandUseColor: enableLandUseColor,
        includeUnassignedLandUse: includeUnassignedLandUse,
        landUseRules: landUseRules,
        includeTerrain: includeTerrain && terrainSummary !== null,
        terrainColor: terrainColor,
      });

      setStatus(`${msg} (${extractFileName(savePath)})`);
      return true;
    } catch (error) {
      console.error("保存中にエラーが発生しました:", error);
      setStatus(`エラー: ${error instanceof Error ? error.message : String(error)}`);
      return false;
    } finally {
      setIsProcessing(false);
    }
  };

  const handleStep1 = async () => {
    const prevStatus = stepStatus;
    setStepStatus("processing");
    try {
      const isSuccess = await handleSelectMap();
      if (!isSuccess) {
        setStepStatus(prevStatus);
        return;
      }
      setStepStatus("step1_done");
    } catch {
      setStepStatus(prevStatus);
    }
  };

  const handleStep2 = async () => {
    const prevStatus = stepStatus;
    setStepStatus("processing");
    try {
      const isSuccess = await handleSplit();
      if (!isSuccess) {
        setStepStatus(prevStatus);
        return;
      }
      setStepStatus("step2_done");
    } catch {
      setStepStatus(prevStatus);
    }
  };

  const handleStep3Quad = async () => {
    const prevStatus = stepStatus;
    setStepStatus("processing");
    try {
      const isSuccess = await handlePolygonSplit();
      if (!isSuccess) {
        setStepStatus(prevStatus);
        return;
      }
      setStepStatus("quad_done");
    } catch {
      setStepStatus(prevStatus);
    }
  };

  const handleStep3Tri = async () => {
    const prevStatus = stepStatus;
    setStepStatus("processing");
    try {
      const isSuccess = await handleTriangleMesh();
      if (!isSuccess) {
        setStepStatus(prevStatus);
        return;
      }
      setStepStatus("tri_done");
    } catch {
      setStepStatus(prevStatus);
    }
  };

  const handleStep4Export = async () => {
    const prevStatus = stepStatus;
    setStepStatus("processing");
    try {
      const isSuccess = await handleSaveFile();
      if (!isSuccess) {
        setStepStatus(prevStatus);
        return;
      }
      setStepStatus("export_done");
    } catch {
      setStepStatus(prevStatus);
    }
  };

  // 状態を初期化して別のGeoJSONファイルを開き直せるようにする
  const handleReset = async () => {
    try {
      await logger.println("[React]「リセット」ボタンクリック:");

      // 1. Rust側の作業用中間ファイルを削除
        const deletedCount = await invoke<number>("clear_working_files");

      // 2. 開いている地図ウィンドウがあれば閉じる
      const existingWin = await WebviewWindow.getByLabel("map-window");
      if (existingWin) {
        await existingWin.close();
      }

      // 3. フロントエンドの状態をすべて初期化
      setFileName(null);
      setSelectedFileName(null);
      setConvertedData(null);
      setCounts(null);
      setQuads([]);
      setTriangles([]);
      setSplitRoute(null);
      setExportFormat("dae");
      setError(null);
      setIsProcessing(false);
      setStepStatus("idle");
      setTerrainFilePath("");
      setTerrainSummary(null);
      setIncludeTerrain(true);
      setTerrainSummary(null);
      setIncludeTerrain(true);
      setPreviewTerrain(null);
      setPreviewBuildingsStr(null);
      setStatus(`リセットしました（中間ファイル ${deletedCount} 件削除）。新しいGeoJSONファイルを開いてください。`);
    } catch (error) {
      console.error("リセット中にエラーが発生しました:", error);
      setStatus(`リセットエラー: ${error instanceof Error ? error.message : String(error)}`);
    }
  };

  const messages: Record<StepStatus, { done: string; next: string }> = {
    idle: {
      done: "",
      next: "まずは「GeoJSONファイルを開く」ボタンを押して、基盤地図情報(国土地理院）からQGISで作成した標高メッシュ.geojsonファイルを読み込ませて下さい。",
    },
    processing: {
      done: "処理を実行中です...",
      next: "完了するまでお待ちください。",
    },
    step1_done: {
      done: "✅ 建物標高.geojsonファイルが読み込まれました。",
      next: "👉 「GeoJSONファイルを分割」ボタンを押して、建物データを普通建物・堅ろう建物・無壁舎建物に分割して下さい。",
    },
    step2_done: {
      done: "✅ 建物データが普通建物・堅ろう建物・無壁舎建物に分割されました。",
      next: "👉 出力目的に応じてどちらか一方を選択して下さい。\n・CityGML / IFC / COLLADA（傾斜屋根あり）で出力する場合：「普通建物を四角形に分割」\n・OBJ / DXF（傾斜屋根なし）で出力する場合：「全てを三角メッシュに分割」",
    },
    quad_done: {
      done: "✅ 普通建物の四角形分割が完了しました（傾斜屋根ありルート）。",
      next: "🎉 出力形式（CityGML / IFC / COLLADA）を選択し、「変換を実行して保存」ボタンを押して下さい。",
    },
    tri_done: {
      done: "✅ 全建物の三角メッシュ分割が完了しました（傾斜屋根なしルート）。",
      next: "🎉 出力形式（OBJ / DXF）を選択し、「変換を実行して保存」ボタンを押して下さい。",
    },
    export_done: {
      done: "✅ 指定されたファイル形式でファイル出力が行われました。",
      next: "🎉 処理が完了しました。必要に応じて、別画面で地図表示を確認してください。",
    },
  };

  // 現在選択可能なフォーマット一覧をルートに応じて絞り込む
  const availableFormats = splitRoute
    ? FORMAT_OPTIONS.filter((opt) => opt.route === splitRoute)
    : FORMAT_OPTIONS;

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100vh" }}>
      <h2>3次元都市モデル制作ツール</h2>

      {/* タブバー上部エリア */}
      <div style={{ display: "flex", borderBottom: "1px solid #ccc", background: "#f5f5f5" }}>
        {TABS.map((tab) => (
          <button
            key={tab.id}
            onClick={() => setActiveTab(tab.id)}
            style={{
              padding: "8px 16px",
              border: "none",
              background: activeTab === tab.id ? "#fff" : "transparent",
              borderBottom: activeTab === tab.id ? "2px solid #007acc" : "none",
              fontWeight: activeTab === tab.id ? "bold" : "normal",
              cursor: "pointer",
            }}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {/* コンテンツ表示エリア */}
      <div style={{ flex: 1, padding: "16px", overflow: "auto" }}>
        {activeTab === "building" && (
          <div style={{ padding: "20px", fontFamily: "sans-serif", maxWidth: "1000px", margin: "0 auto" }}>
            {/* ステップ1: ファイル読み込み */}
            <div
              style={{
                marginBottom: "16px",
                display: "flex",
                flexWrap: "wrap",
                gap: "12px",
                alignItems: "center",
              }}
            >
              <button
                onClick={handleStep1}
                style={{ padding: "8px 16px", cursor: "pointer", whiteSpace: "nowrap" }}
                disabled={stepStatus !== "idle"}
              >
                GeoJSONファイルを開く
              </button>

              <button
                onClick={handleReset}
                disabled={isProcessing || stepStatus === "idle"}
                style={{
                  padding: "8px 16px",
                  cursor: isProcessing || stepStatus === "idle" ? "not-allowed" : "pointer",
                  backgroundColor: "#f0f0f0",
                  border: "1px solid #bbb",
                  borderRadius: "4px",
                  whiteSpace: "nowrap",
                }}
              >
                リセット
              </button>

              <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
                <label style={{ fontSize: "12px", whiteSpace: "nowrap" }}>変換元の座標系:</label>

                {/* 2行表示対応カスタムドロップダウン */}
                <div ref={epsgDropdownRef} style={{ position: "relative", minWidth: "240px" }}>
                  {(() => {
                    const currentZone =
                      JPR_ZONES.find((z) => z.epsg === selectedEpsg) || JPR_ZONES[6];
                    // "第7系（石川・富山・岐阜・愛知）" を 系番号 と 地域名 に分割
                    const match = currentZone.label.match(/^(.+?)（(.+?)）$/);
                    const zoneTitle = match ? match[1] : currentZone.label;
                    const regionText = match ? match[2] : "";

                    return (
                      <button
                        type="button"
                        disabled={stepStatus !== "idle"}
                        onClick={() => setIsEpsgMenuOpen((prev) => !prev)}
                        style={{
                          width: "100%",
                          padding: "5px 10px",
                          textAlign: "left",
                          backgroundColor: stepStatus !== "idle" ? "#f5f5f5" : "#fff",
                          border: "1px solid #aaa",
                          borderRadius: "4px",
                          cursor: stepStatus !== "idle" ? "not-allowed" : "pointer",
                          display: "flex",
                          justifyContent: "space-between",
                          alignItems: "center",
                          gap: "8px",
                        }}
                      >
                        <div style={{ lineHeight: "1.35" }}>
                          <div style={{ fontSize: "12px", fontWeight: "bold", color: "#222" }}>
                            {zoneTitle}（{currentZone.epsg}）
                          </div>
                          {regionText && (
                            <div style={{ fontSize: "11px", color: "#555" }}>{regionText}</div>
                          )}
                        </div>
                        <span style={{ fontSize: "10px", color: "#666" }}>▼</span>
                      </button>
                    );
                  })()}

                  {isEpsgMenuOpen && stepStatus === "idle" && (
                    <div
                      style={{
                        position: "absolute",
                        top: "calc(100% + 2px)",
                        left: 0,
                        width: "300px",
                        maxHeight: "320px",
                        overflowY: "auto",
                        backgroundColor: "#fff",
                        border: "1px solid #888",
                        borderRadius: "4px",
                        boxShadow: "0 4px 12px rgba(0, 0, 0, 0.2)",
                        zIndex: 100,
                      }}
                    >
                      {JPR_ZONES.map((z) => {
                        const match = z.label.match(/^(.+?)（(.+?)）$/);
                        const zoneTitle = match ? match[1] : z.label;
                        const regionText = match ? match[2] : "";
                        const isSelected = z.epsg === selectedEpsg;

                        return (
                          <div
                            key={z.epsg}
                            onClick={() => {
                              setSelectedEpsg(z.epsg);
                              setIsEpsgMenuOpen(false);
                            }}
                            style={{
                              padding: "6px 10px",
                              borderBottom: "1px solid #eee",
                              backgroundColor: isSelected ? "#e6f3ff" : "#fff",
                              cursor: "pointer",
                              lineHeight: "1.35",
                            }}
                            onMouseEnter={(e) => {
                              if (!isSelected) e.currentTarget.style.backgroundColor = "#f5f7fa";
                            }}
                            onMouseLeave={(e) => {
                              e.currentTarget.style.backgroundColor = isSelected ? "#e6f3ff" : "#fff";
                            }}
                          >
                            <div style={{ fontSize: "12px", fontWeight: "bold", color: "#222" }}>
                              {zoneTitle}（{z.epsg}）
                            </div>
                            {regionText && (
                              <div style={{ fontSize: "11px", color: "#555" }}>{regionText}</div>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>
              </div>
            </div>

            <div style={{ fontSize: "14px", marginBottom: "16px" }}>
              <p>開いているファイル： {fileName ?? "未選択"}</p>
              <p style={{ fontSize: "12px", marginLeft: "10px" }}>
                データ件数：{" "}
                <strong>{Array.isArray(convertedData?.features) ? convertedData.features.length : 0}</strong> 件
              </p>
            </div>

            {/* ステップ2: 建物種別分割 */}
            <div style={{ marginBottom: "20px", display: "flex", gap: "12px", alignItems: "center" }}>
              <button
                onClick={handleStep2}
                disabled={stepStatus !== "step1_done"}
                style={{ padding: "8px 16px", cursor: "pointer" }}
              >
                {isProcessing && stepStatus === "processing" ? "処理中..." : "GeoJSONファイルを分割"}
              </button>
              {counts && (
                <ul style={{ fontSize: "14px" }}>
                  <li>普通建物: {counts.futsuCount.toLocaleString()} 件</li>
                  <li>堅ろう建物: {counts.kenrouCount.toLocaleString()} 件</li>
                  <li>無壁舎建物: {counts.muhekishaCount.toLocaleString()} 件</li>
                  {counts.skippedCount > 0 && (
                    <li>対象外（スキップ）: {counts.skippedCount.toLocaleString()} 件</li>
                  )}
                </ul>
              )}
            </div>

            {/* ステップ3: 排他分岐エリア（ルートA: 四角形分割 / ルートB: 三角メッシュ分割） */}
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "1fr 1fr",
                gap: "16px",
                marginBottom: "20px",
              }}
            >
              {/* ルートA: 傾斜屋根あり（CityGML / IFC / COLLADA用） */}
              <div
                style={{
                  padding: "14px",
                  border: splitRoute === "quad" ? "2px solid #007acc" : "1px solid #ccc",
                  borderRadius: "6px",
                  backgroundColor: splitRoute === "tri" ? "#f2f2f2" : "#fff",
                  opacity: splitRoute === "tri" ? 0.6 : 1,
                }}
              >
                <div style={{ fontWeight: "bold", fontSize: "14px", marginBottom: "6px" }}>
                  ルートA：傾斜屋根あり（CityGML / IFC / COLLADA）
                </div>
                <p style={{ fontSize: "12px", color: "#555", marginBottom: "10px" }}>
                  普通建物のみ四角形の集合に分割します。
                </p>
                <button
                  onClick={handleStep3Quad}
                  disabled={isProcessing || stepStatus !== "step2_done"}
                  style={{ padding: "8px 16px", cursor: "pointer" }}
                >
                  普通建物を四角形に分割
                </button>
                <p style={{ fontSize: "14px", marginTop: "8px" }}>
                  分割された四角形の数: <strong>{quads.length.toLocaleString()}</strong>
                </p>
              </div>

              {/* ルートB: 傾斜屋根なし（OBJ / DXF用） */}
              <div
                style={{
                  padding: "14px",
                  border: splitRoute === "tri" ? "2px solid #007acc" : "1px solid #ccc",
                  borderRadius: "6px",
                  backgroundColor: splitRoute === "quad" ? "#f2f2f2" : "#fff",
                  opacity: splitRoute === "quad" ? 0.6 : 1,
                }}
              >
                <div style={{ fontWeight: "bold", fontSize: "14px", marginBottom: "6px" }}>
                  ルートB：傾斜屋根なし（OBJ / DXF）
                </div>
                <p style={{ fontSize: "12px", color: "#555", marginBottom: "10px" }}>
                  普通・堅ろう・無壁舎の全てを三角メッシュに分割します。
                </p>
                <button
                  onClick={handleStep3Tri}
                  disabled={isProcessing || stepStatus !== "step2_done"}
                  style={{ padding: "8px 16px", cursor: "pointer" }}
                >
                  全てを三角メッシュに分割
                </button>
                <p style={{ fontSize: "14px", marginTop: "8px" }}>
                  分割された三角形の数: <strong>{triangles.length.toLocaleString()}</strong>
                </p>
              </div>
            </div>

            {error && <p style={{ color: "red", fontSize: "14px" }}>{error}</p>}

            <div style={{ paddingLeft: "4px", fontFamily: "monospace", fontSize: "14px", marginBottom: "12px" }}>
              <p>進行状況：{status}</p>
            </div>

            {/* ステップ4（最終出力）: 出力形式の選択と変換・保存 */}
            <div
              style={{
                marginBottom: "20px",
                padding: "12px",
                backgroundColor: "#f8f9fa",
                border: "1px solid #ddd",
                borderRadius: "6px",
                display: "flex",
                gap: "12px",
                alignItems: "center",
              }}
            >
              <label style={{ fontWeight: "bold", fontSize: "14px" }}>出力ファイル形式:</label>
              <select
                value={exportFormat}
                onChange={(e) => setExportFormat(e.target.value as ExportFormat)}
                disabled={isProcessing || !splitRoute}
                style={{ padding: "6px 10px", fontSize: "14px" }}
              >
                {availableFormats.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </select>
              <button
                onClick={handleStep4Export}
                disabled={
                  isProcessing ||
                  (stepStatus !== "quad_done" && stepStatus !== "tri_done" && stepStatus !== "export_done")
                }
                style={{
                  padding: "8px 18px",
                  cursor: "pointer",
                  fontWeight: "bold",
                  backgroundColor: "#007acc",
                  color: "#fff",
                  border: "none",
                  borderRadius: "4px",
                }}
              >
                {isProcessing ? "変換・保存中..." : "変換を実行して保存"}
              </button>
            </div>
          </div>
        )}

        {activeTab === "rooftype" && (
          <div style={{ padding: "20px", fontFamily: "sans-serif", maxWidth: "800px", margin: "0 auto" }}>
            <h3>普通建物の屋根形状設定（傾斜屋根ありルート用）</h3>
            <p style={{ fontSize: "13px", color: "#555", marginBottom: "16px" }}>
              CityGML / IFC / COLLADA 出力時に、普通建物（四角形分割メッシュ）へ適用する屋根形状を選択します。
              <br />
              ※ 堅ろう建物・無壁舎は選択に関わらず陸屋根（フラットルーフ）で生成されます。
            </p>

            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: "12px", marginBottom: "20px" }}>
              {[
                {
                  id: "gable" as RoofType,
                  title: "切妻屋根（きりづま）",
                  desc: "長辺方向に棟を通し、2方向に傾斜面を持つ標準的な屋根形状です。",
                },
                {
                  id: "hip" as RoofType,
                  title: "寄棟屋根（よせむね）",
                  desc: "4方向すべてに傾斜面を持つ屋根形状です（妻壁なし）。",
                },
                {
                  id: "shed" as RoofType,
                  title: "片流れ屋根（かたながれ）",
                  desc: "片側の軒から反対側へ向かって1方向に傾斜する屋根形状です。",
                },
                {
                  id: "flat" as RoofType,
                  title: "陸屋根（ろくやね・フラット）",
                  desc: "傾斜をつけず水平な屋上として生成します。",
                },
              ].map((item) => (
                <label
                  key={item.id}
                  style={{
                    display: "block",
                    padding: "14px",
                    border: roofType === item.id ? "2px solid #007acc" : "1px solid #ccc",
                    borderRadius: "6px",
                    backgroundColor: roofType === item.id ? "#f0f8ff" : "#fff",
                    cursor: "pointer",
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: "2px", fontWeight: "bold", marginBottom: "6px" }}>
                    <input
                      type="radio"
                      name="roofType"
                      value={item.id}
                      checked={roofType === item.id}
                      onChange={() => setRoofType(item.id)}
                    />
                    <span>{item.title}</span>
                  </div>
                  <p style={{ fontSize: "12px", color: "#555", margin: 0, paddingLeft: "22px" }}>
                    {item.desc}
                  </p>
                </label>
              ))}
            </div>

            <div
              style={{
                padding: "14px",
                border: "1px solid #ddd",
                borderRadius: "6px",
                backgroundColor: "#f9f9f9",
                marginBottom: "16px",
              }}
            >
              <label style={{ fontWeight: "bold", fontSize: "14px", display: "block", marginBottom: "8px" }}>
                屋根勾配（スパン幅に対する立ち上がり比率）: {(roofSlopeRatio * 10).toFixed(1)} 寸勾配相当（比率 {roofSlopeRatio}）
              </label>
              <input
                type="range"
                min={0.1}
                max={0.5}
                step={0.05}
                value={roofSlopeRatio}
                disabled={roofType === "flat"}
                onChange={(e) => setRoofSlopeRatio(parseFloat(e.target.value))}
                style={{ width: "300px"}}
              />
              <div style={{ fontSize: "12px", color: "#666", marginTop: "4px" }}>
                緩勾配 (0.10 / 2寸) 〜 標準 (0.25 / 5寸) 〜 急勾配 (0.50 / 10寸)
              </div>
            </div>

            <button
              onClick={() => setActiveTab("building")}
              style={{
                padding: "8px 18px",
                backgroundColor: "#007acc",
                color: "#fff",
                border: "none",
                borderRadius: "4px",
                cursor: "pointer",
                fontWeight: "bold",
              }}
            >
              設定を確定して「建物モデル」タブへ戻る
            </button>
          </div>
        )}
        {activeTab === "landuse" && (
          <div style={{ padding: "20px", fontFamily: "sans-serif", maxWidth: "860px", margin: "0 auto" }}>
            <h3>用途地域による色分け・出力フィルタ設定</h3>
            <p style={{ fontSize: "13px", color: "#555", marginBottom: "16px" }}>
              GeoJSONの「用途地域」属性に基づき、3Dモデル（COLLADA / IFC）のマテリアル色分けや、出力対象とする地域の絞り込みを行います。
            </p>

            {/* 色分け有効化 ＆ 未設定建物の扱い */}
            <div
              style={{
                padding: "14px",
                border: "1px solid #ddd",
                borderRadius: "6px",
                backgroundColor: "#f8f9fa",
                marginBottom: "16px",
                display: "flex",
                flexDirection: "column",
                gap: "10px",
              }}
            >
              <label style={{ display: "flex", alignItems: "center", gap: "8px", fontWeight: "bold", cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={enableLandUseColor}
                  onChange={(e) => setEnableLandUseColor(e.target.checked)}
                />
                <span>用途地域ごとの配色を3Dモデルに適用する（OFFの場合は標準の屋根・外壁色を使用）</span>
              </label>

              <label style={{ display: "flex", alignItems: "center", gap: "8px", fontSize: "14px", cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={includeUnassignedLandUse}
                  onChange={(e) => setIncludeUnassignedLandUse(e.target.checked)}
                />
                <span>「用途地域」が未設定（null / 区域外）の建物も出力対象に含める</span>
              </label>
            </div>

            {/* 一括操作ボタン */}
            <div style={{ display: "flex", gap: "10px", marginBottom: "12px" }}>
              <button
                onClick={() =>
                  setLandUseRules((prev) => prev.map((r) => ({ ...r, enabled: true })))
                }
                style={{ padding: "6px 12px", cursor: "pointer", fontSize: "13px" }}
              >
                すべて選択
              </button>
              <button
                onClick={() =>
                  setLandUseRules((prev) => prev.map((r) => ({ ...r, enabled: false })))
                }
                style={{ padding: "6px 12px", cursor: "pointer", fontSize: "13px" }}
              >
                すべて解除
              </button>
              <button
                onClick={() => setLandUseRules(DEFAULT_LAND_USE_RULES)}
                style={{ padding: "6px 12px", cursor: "pointer", fontSize: "13px", marginLeft: "auto" }}
              >
                標準配色に戻す
              </button>
            </div>

            {/* 13用途地域一覧テーブル */}
            <table
              style={{
                width: "100%",
                borderCollapse: "collapse",
                fontSize: "14px",
                marginBottom: "20px",
              }}
            >
              <thead>
                <tr style={{ backgroundColor: "#eee", borderBottom: "2px solid #ccc" }}>
                  <th style={{ padding: "8px", textAlign: "center", width: "70px" }}>出力対象</th>
                  <th style={{ padding: "8px", textAlign: "left" }}>用途地域名</th>
                  <th style={{ padding: "8px", textAlign: "center", width: "140px" }}>マテリアル色</th>
                </tr>
              </thead>
              <tbody>
                {landUseRules.map((rule, index) => (
                  <tr key={rule.name} style={{ borderBottom: "1px solid #e0e0e0" }}>
                    <td style={{ padding: "6px", textAlign: "center" }}>
                      <input
                        type="checkbox"
                        checked={rule.enabled}
                        onChange={(e) => {
                          const checked = e.target.checked;
                          setLandUseRules((prev) =>
                            prev.map((item, i) => (i === index ? { ...item, enabled: checked } : item))
                          );
                        }}
                      />
                    </td>
                    <td style={{ padding: "6px 8px" }}>{rule.name}</td>
                    <td style={{ padding: "6px", textAlign: "center" }}>
                      <label
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: "8px",
                          padding: "4px 10px",
                          borderRadius: "4px",
                          border: "1px solid #999",
                          backgroundColor: "#fff",
                          cursor: enableLandUseColor ? "pointer" : "not-allowed",
                          opacity: enableLandUseColor ? 1 : 0.55,
                          position: "relative",
                        }}
                      >
                        {/* 設定した色で確実に見せるカラーボックス */}
                        <span
                          style={{
                            display: "inline-block",
                            width: "22px",
                            height: "18px",
                            borderRadius: "3px",
                            border: "1px solid rgba(0, 0, 0, 0.35)",
                            backgroundColor: rule.color,
                          }}
                        />
                        <span style={{ fontFamily: "monospace", fontSize: "12px", color: "#333" }}>
                          {rule.color.toUpperCase()}
                        </span>

                        {/* 透明化して重ねたネイティブのカラーピッカー */}
                        <input
                          type="color"
                          value={rule.color}
                          disabled={!enableLandUseColor}
                          onChange={(e) => {
                            const newColor = e.target.value;
                            setLandUseRules((prev) =>
                              prev.map((item, i) => (i === index ? { ...item, color: newColor } : item))
                            );
                          }}
                          style={{
                            position: "absolute",
                            inset: 0,
                            width: "100%",
                            height: "100%",
                            opacity: 0,
                            cursor: enableLandUseColor ? "pointer" : "not-allowed",
                          }}
                        />
                      </label>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>

            <button
              onClick={() => setActiveTab("building")}
              style={{
                padding: "8px 18px",
                backgroundColor: "#007acc",
                color: "#fff",
                border: "none",
                borderRadius: "4px",
                cursor: "pointer",
                fontWeight: "bold"
              }}
            >
              設定を確定して「建物モデル」タブへ戻る
            </button>
          </div>
        )}
                {activeTab === "terrain" && (
          <div style={{ display: "flex", flexDirection: "column", gap: "12px", fontSize: "13px" }}>
            {/* 1段目: 地形メッシュ出力の有効化 */}
            <label
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "6px",
                fontWeight: "bold",
                width: "fit-content",
                cursor: "pointer",
              }}
            >
              <input
                type="checkbox"
                checked={includeTerrain}
                onChange={(e) => setIncludeTerrain(e.target.checked)}
                style={{ width: "auto", margin: 0, cursor: "pointer" }}
              />
              <span>3Dモデル書き出し時に地形メッシュを含める</span>
            </label>

            {/* 2段目: 左側に「標高データ選択」・右側に「地形モデルの出力形式＆保存」を横並び配置 */}
            <div
              style={{
                display: "flex",
                flexWrap: "wrap",
                gap: "12px",
                alignItems: "center",
                padding: "8px 10px",
                backgroundColor: "#f8f9fa",
                border: "1px solid #ddd",
                borderRadius: "6px",
              }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: "8px", minWidth: 0 }}>
                <button
                  type="button"
                  onClick={async () => {
                    const selected = await open({
                      multiple: false,
                      filters: [
                        { name: "標高データ (DEM XML / GeoJSON)", extensions: ["xml", "geojson", "json"] },
                      ],
                    });
                    if (typeof selected === "string") {
                      setTerrainFilePath(selected);
                      setTerrainSummary(null);
                      setPreviewTerrain(null);
                    }
                  }}
                  style={{ whiteSpace: "nowrap", cursor: "pointer" }}
                >
                  標高データ (XML / GeoJSON) を選択...
                </button>
                <span
                  style={{
                    color: "#555",
                    maxWidth: "220px",
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                  title={terrainFilePath || "未選択"}
                >
                  {terrainFilePath ? terrainFilePath.split(/[\\/]/).pop() : "未選択"}
                </span>
              </div>

              {/* 右側: 地形モデルの出力形式と単体保存ボタン */}
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: "8px",
                  marginLeft: "auto",
                  flexWrap: "wrap",
                }}
              >
                <label style={{ fontWeight: "bold", fontSize: "13px", whiteSpace: "nowrap" }}>
                  地形モデルの出力形式:
                </label>
                <select
                  value={terrainExportFormat}
                  onChange={(e) => setTerrainExportFormat(e.target.value as ExportFormat)}
                  disabled={!terrainSummary || isExportingTerrain}
                  style={{ padding: "4px 8px", fontSize: "13px" }}
                >
                  <option value="dae">COLLADA (.dae)</option>
                  <option value="gml">CityGML (.gml)</option>
                  <option value="ifc">IFC (.ifc)</option>
                  <option value="obj">Wavefront OBJ (.obj)</option>
                  <option value="dxf">AutoCAD DXF (.dxf)</option>
                </select>

                <button
                  type="button"
                  disabled={!terrainSummary || isExportingTerrain}
                  onClick={async () => {
                    try {
                      const ext = terrainExportFormat;
                      const baseName = terrainFilePath
                        ? extractFileName(terrainFilePath).replace(/\.[^/.]+$/, "")
                        : "terrain_model";

                      const outPath = await save({
                        title: "地形3Dモデルを保存",
                        defaultPath: `${baseName}.${ext}`,
                        filters: [
                          {
                            name: `${ext.toUpperCase()} ファイル`,
                            extensions: [ext],
                          },
                        ],
                      });
                      if (!outPath) return;

                      setIsExportingTerrain(true);
                      const msg = await invoke<string>("export_terrain_model", {
                        savePath: outPath,
                        format: terrainExportFormat,
                        epsg: selectedEpsg,
                        terrainColor: terrainColor,
                      });
                      setStatus(`${msg} (${extractFileName(outPath)})`);
                      alert(msg);
                    } catch (err) {
                      alert(`地形モデル出力エラー: ${err}`);
                    } finally {
                      setIsExportingTerrain(false);
                    }
                  }}
                  style={{
                    padding: "5px 14px",
                    backgroundColor: !terrainSummary || isExportingTerrain ? "#a5c8a7" : "#2e7d32",
                    color: "#fff",
                    border: "none",
                    borderRadius: "4px",
                    fontWeight: "bold",
                    whiteSpace: "nowrap",
                    cursor: !terrainSummary || isExportingTerrain ? "not-allowed" : "pointer",
                  }}
                >
                  {isExportingTerrain ? "地形を保存中..." : "地形モデルを保存"}
                </button>
              </div>
            </div>

            {/* 3段目: メッシュ間隔・建物範囲切り抜き・地形カラー */}
            <div style={{ display: "flex", flexWrap: "wrap", gap: "18px", alignItems: "center" }}>
              <label style={{ display: "inline-flex", alignItems: "center", gap: "6px", width: "fit-content" }}>
                <span>メッシュ間隔 (m):</span>
                <input
                  type="number"
                  min={1}
                  max={50}
                  step={1}
                  value={terrainGridStep}
                  onChange={(e) => setTerrainGridStep(Number(e.target.value) || 5)}
                  style={{ width: "64px", padding: "3px 6px" }}
                />
              </label>

              <label
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: "6px",
                  width: "fit-content",
                  cursor: "pointer",
                }}
              >
                <input
                  type="checkbox"
                  checked={clipTerrainToBuildings}
                  onChange={(e) => setClipTerrainToBuildings(e.target.checked)}
                  style={{ width: "auto", margin: 0, cursor: "pointer" }}
                />
                <span>建物範囲（+30m余白）で切り抜く</span>
              </label>

              <div style={{ display: "inline-flex", alignItems: "center", gap: "6px" }}>
                <span>地形カラー:</span>
                <label
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: "8px",
                    padding: "4px 10px",
                    borderRadius: "4px",
                    border: "1px solid #999",
                    backgroundColor: "#fff",
                    cursor: includeTerrain ? "pointer" : "not-allowed",
                    opacity: includeTerrain ? 1 : 0.55,
                    position: "relative",
                  }}
                >
                  <span
                    style={{
                      display: "inline-block",
                      width: "22px",
                      height: "18px",
                      borderRadius: "3px",
                      border: "1px solid rgba(0, 0, 0, 0.35)",
                      backgroundColor: terrainColor,
                    }}
                  />
                  <span style={{ fontFamily: "monospace", fontSize: "12px", color: "#333" }}>
                    {terrainColor.toUpperCase()}
                  </span>

                  <input
                    type="color"
                    value={terrainColor}
                    disabled={!includeTerrain}
                    onChange={(e) => setTerrainColor(e.target.value)}
                    style={{
                      position: "absolute",
                      inset: 0,
                      width: "100%",
                      height: "100%",
                      opacity: 0,
                      cursor: includeTerrain ? "pointer" : "not-allowed",
                    }}
                  />
                </label>
              </div>
            </div>

            {/* 4段目: 地形メッシュ生成ボタン */}
            <div>
              <button
                type="button"
                disabled={!terrainFilePath || isBuildingTerrain}
                onClick={async () => {
                  setIsBuildingTerrain(true);
                  setPreviewTerrain(null);
                  setPreviewBuildingsStr(null);
                  try {
                    const res = await invoke<{
                      point_count: number;
                      triangle_count: number;
                      min_elevation: number;
                      max_elevation: number;
                    }>("generate_terrain_mesh", {
                      inputPath: terrainFilePath,
                      gridStepM: terrainGridStep,
                      clipToBuildings: clipTerrainToBuildings,
                      epsg: selectedEpsg,
                    });
                    setTerrainSummary(res);

                    const previewRes = await invoke<{
                      terrain: TerrainGridData | null;
                      buildings_geojson: string | null;
                    }>("get_3d_preview_data");
                    setPreviewTerrain(previewRes.terrain);
                    setPreviewBuildingsStr(previewRes.buildings_geojson);
                  } catch (err) {
                    alert(`地形メッシュ生成エラー: ${err}`);
                  } finally {
                    setIsBuildingTerrain(false);
                  }
                }}
                style={{
                  padding: "6px 16px",
                  cursor: !terrainFilePath || isBuildingTerrain ? "not-allowed" : "pointer",
                }}
              >
                {isBuildingTerrain ? "地形メッシュ生成中..." : "地形メッシュを生成"}
              </button>
            </div>

            {/* 5段目: 生成結果サマリー */}
            {terrainSummary && (
              <div
                style={{
                  padding: "8px 12px",
                  backgroundColor: "#f4f7f2",
                  border: "1px solid #c5d4be",
                  borderRadius: "4px",
                }}
              >
                <div>
                  生成完了: 格子点数 <strong>{terrainSummary.point_count.toLocaleString()}</strong> 点 / 三角形数{" "}
                  <strong>{terrainSummary.triangle_count.toLocaleString()}</strong> 枚
                </div>
                <div>
                  標高範囲: <strong>{terrainSummary.min_elevation.toFixed(2)} m</strong> 〜{" "}
                  <strong>{terrainSummary.max_elevation.toFixed(2)} m</strong>
                </div>
              </div>
            )}

            {/* 6段目: 3Dプレビューと表示コントロール */}
            {previewTerrain && (
              <div style={{ display: "flex", flexDirection: "column", gap: "8px", marginTop: "2px" }}>
                <div
                  style={{
                    display: "flex",
                    flexWrap: "wrap",
                    gap: "16px",
                    alignItems: "center",
                    fontSize: "12px",
                  }}
                >
                  <label
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: "5px",
                      width: "fit-content",
                      cursor: "pointer",
                    }}
                  >
                    <input
                      type="checkbox"
                      checked={previewShowBuildings}
                      onChange={(e) => setPreviewShowBuildings(e.target.checked)}
                      style={{ width: "auto", margin: 0, cursor: "pointer" }}
                    />
                    <span>建物を重ねて表示</span>
                  </label>

                  <label
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: "5px",
                      width: "fit-content",
                      cursor: "pointer",
                    }}
                  >
                    <input
                      type="checkbox"
                      checked={previewShowWireframe}
                      onChange={(e) => setPreviewShowWireframe(e.target.checked)}
                      style={{ width: "auto", margin: 0, cursor: "pointer" }}
                    />
                    <span>メッシュ線を表示</span>
                  </label>

                  <label
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: "6px",
                      width: "fit-content",
                    }}
                  >
                    <span>高さ強調倍率:</span>
                    <input
                      type="range"
                      min={0.5}
                      max={5.0}
                      step={0.5}
                      value={previewZScale}
                      onChange={(e) => setPreviewZScale(Number(e.target.value))}
                      style={{ width: "90px", cursor: "pointer" }}
                    />
                    <span style={{ fontFamily: "monospace", minWidth: "36px" }}>
                      {previewZScale.toFixed(1)}x
                    </span>
                  </label>

                  <button
                    type="button"
                    onClick={async () => {
                      const res = await invoke<{
                        terrain: TerrainGridData | null;
                        buildings_geojson: string | null;
                      }>("get_3d_preview_data");
                      setPreviewTerrain(res.terrain);
                      setPreviewBuildingsStr(res.buildings_geojson);
                    }}
                    style={{ marginLeft: "auto", padding: "3px 8px", fontSize: "12px", cursor: "pointer" }}
                  >
                    プレビュー再読み込み
                  </button>
                </div>

                <TerrainPreview3D
                  terrain={previewTerrain}
                  buildingsGeoJsonStr={previewBuildingsStr}
                  terrainColor={terrainColor}
                  showBuildings={previewShowBuildings}
                  showWireframe={previewShowWireframe}
                  zExaggeration={previewZScale}
                  enableLandUseColor={enableLandUseColor}
                  includeUnassignedLandUse={includeUnassignedLandUse}
                  landUseRules={landUseRules}
                />
                <div style={{ fontSize: "11px", color: "#666" }}>
                  操作方法: 左ドラッグで回転 / ホイールでズーム / 右ドラッグで平行移動
                </div>
              </div>
            )}
          </div>
        )}
      </div>

      <div className="progress-box">
        {/* {statusMessage && (
          <div style={{ marginBottom: '16px', padding: '8px', backgroundColor: '#f0f4f8', borderRadius: '4px', fontSize: '14px', }}>
            {statusMessage}
          </div>
        )} */}
        {messages[stepStatus].done && <p><strong>{messages[stepStatus].done}</strong></p>}
        <p>{messages[stepStatus].next}</p>
        <div>
          <button onClick={handleInit} style={{ padding: '8px 16px', width: '120px', marginLeft: 'auto', cursor: 'pointer' }}>ログ新規作成</button>
          <button onClick={handleAction} style={{ padding: '8px 16px', width: '120px', marginLeft: 'auto', cursor: 'pointer' }}>ログ追記</button>
        </div>
      </div>
    </div>
  );
}

// 2. 別画面（地図表示）コンポーネント
function MapScreen() {
  const mapContainerRef = useRef<HTMLDivElement | null>(null);
  const mapInstanceRef = useRef<import("maplibre-gl").Map | null>(null);
  const popupRef = useRef<import("maplibre-gl").Popup | null>(null);
  const latestDataRef = useRef<FeatureCollection | null>(null);

  const [viewState] = useState({
    longitude: 136.9,
    latitude: 35.185,
    zoom: 14,
  });

  // 読み込んだデータから動的に計算される標高レンジ（初期値は仮レンジ）
  const [elevRange, setElevRange] = useState<{ min: number; max: number }>({
    min: 0,
    max: 10,
  });

  // 最小値〜最大値から5段階の補間式（MapLibre Expression）を生成
  const buildElevationColorExpression = (minVal: number, maxVal: number): any => {
    const safeMin = Number.isFinite(minVal) ? minVal : 0;
    // 最大値と最小値が同じ（完全に平坦なデータ）の場合はわずかに幅を持たせる
    const safeMax = Number.isFinite(maxVal) && maxVal > safeMin ? maxVal : safeMin + 1.0;
    const step = (safeMax - safeMin) / 4;

    return [
      "interpolate",
      ["linear"],
      ["coalesce", ["to-number", ["get", "標高"]], ["to-number", ["get", "elevation"]], safeMin],
      safeMin,
      "#2c7bb6",
      safeMin + step,
      "#abd9e9",
      safeMin + step * 2,
      "#ffffbf",
      safeMin + step * 3,
      "#fdae61",
      safeMax,
      "#d7191c",
    ];
  };

  // FeatureCollection 全件から標高の最小値・最大値を算出
  const computeElevationMinMax = (data: FeatureCollection): { min: number; max: number } => {
    let min = Infinity;
    let max = -Infinity;

    for (const feat of data.features) {
      const props = feat.properties;
      if (!props) continue;
      const raw = props["標高"] ?? props["elevation"];
      const num = typeof raw === "number" ? raw : typeof raw === "string" ? parseFloat(raw) : NaN;
      if (Number.isFinite(num)) {
        if (num < min) min = num;
        if (num > max) max = num;
      }
    }

    if (!Number.isFinite(min) || !Number.isFinite(max)) {
      return { min: 0, max: 10 };
    }
    return { min, max };
  };

  const lineLayerStyle: LineLayerSpecification = {
    id: "geojson-line",
    type: "line",
    source: "my-geojson",
    paint: {
      "line-color": "#333333",
      "line-width": 1,
    },
  };

  // GeoJSONの座標を再帰的に取り出し、表示範囲（bounds）を計算する
  const getGeoJsonBounds = (
    data: FeatureCollection,
    maplibre: typeof import("maplibre-gl")
  ) => {
    const bounds = new maplibre.LngLatBounds();
    const visit = (value: unknown) => {
      if (!Array.isArray(value)) return;
      if (
        value.length >= 2 &&
        typeof value[0] === "number" &&
        typeof value[1] === "number"
      ) {
        bounds.extend([value[0], value[1]]);
        return;
      }
      value.forEach(visit);
    };
    data.features.forEach((feature) => {
      if (feature.geometry) {
        if (feature.geometry.type === "GeometryCollection") {
          feature.geometry.geometries.forEach((geometry) => {
            if ("coordinates" in geometry) visit(geometry.coordinates);
          });
        } else {
          visit(feature.geometry.coordinates);
        }
      }
    });
    return bounds;
  };

  useEffect(() => {
    if (!mapContainerRef.current || mapInstanceRef.current) return;

    let cancelled = false;
    let unlisten: (() => void) | undefined;

    void (async () => {
      const maplibre = await import("maplibre-gl");
      if (cancelled || !mapContainerRef.current) return;

      const map = new maplibre.Map({
        container: mapContainerRef.current,
        style: {
          version: 8,
          sources: {
            gsi: {
              type: "raster",
              tiles: ["https://tile.openstreetmap.org/{z}/{x}/{y}.png"],
              tileSize: 256,
              attribution: "&copy; OpenStreetMap contributors",
            },
          },
          layers: [
            {
              id: "gsi-layer",
              type: "raster",
              source: "gsi",
            },
          ],
        },
        center: [viewState.longitude, viewState.latitude],
        zoom: viewState.zoom,
      });

      map.addControl(new maplibre.NavigationControl(), "top-right");
      mapInstanceRef.current = map;

      // データを地図に反映して標高レンジ・カラー式・中心を更新する共通関数
      const applyGeoJsonToMap = (data: FeatureCollection) => {
        const range = computeElevationMinMax(data);
        setElevRange(range);
        const colorExpr = buildElevationColorExpression(range.min, range.max);

        if (map.getSource("my-geojson")) {
          (map.getSource("my-geojson") as import("maplibre-gl").GeoJSONSource).setData(data);
          if (map.getLayer("geojson-fill")) {
            map.setPaintProperty("geojson-fill", "fill-color", colorExpr);
          }
        } else {
          map.addSource("my-geojson", {
            type: "geojson",
            data: data,
          });
          const fillLayerStyle: FillLayerSpecification = {
            id: "geojson-fill",
            type: "fill",
            source: "my-geojson",
            paint: {
              "fill-color": colorExpr,
              "fill-opacity": 0.75,
            },
          };
          map.addLayer(fillLayerStyle);
          map.addLayer(lineLayerStyle);
        }

        const bounds = getGeoJsonBounds(data, maplibre);
        if (!bounds.isEmpty()) {
          map.fitBounds(bounds, { padding: 40, maxZoom: 18, duration: 0 });
        }
      };

      map.on("load", () => {
        if (latestDataRef.current) {
          applyGeoJsonToMap(latestDataRef.current);
        }
      });

      map.on("click", "geojson-fill", (e) => {
        if (!e.features || e.features.length === 0) return;

        const props = e.features[0].properties || {};
        const rows = Object.entries(props)
          .map(
            ([key, val]) =>
              `<tr>
                <th style="text-align:left; padding:2px 8px 2px 0; border-bottom:1px solid #eee; color:#555;">${key}</th>
                <td style="padding:2px 2px; border-bottom:1px solid #eee;">${val ?? "-"}</td>
              </tr>`
          )
          .join("");

        const html = `
          <div style="max-height:240px; overflow-y:auto; font-size:12px; font-family:sans-serif;">
            <div style="font-weight:bold; margin-bottom:6px; border-bottom:2px solid #007acc; padding-bottom:2px;">
              建築物属性情報
            </div>
            <table style="border-collapse:collapse; width:100%;">
              <tbody>${rows}</tbody>
            </table>
          </div>
        `;

        popupRef.current?.remove();
        popupRef.current = new maplibre.Popup({ maxWidth: "320px" })
          .setLngLat(e.lngLat)
          .setHTML(html)
          .addTo(map);
      });

      map.on("mouseenter", "geojson-fill", () => {
        map.getCanvas().style.cursor = "pointer";
      });
      map.on("mouseleave", "geojson-fill", () => {
        map.getCanvas().style.cursor = "";
      });

      unlisten = await listen<FeatureCollection>("load-map-data", (event) => {
        latestDataRef.current = event.payload;
        if (map.isStyleLoaded()) {
          applyGeoJsonToMap(event.payload);
        }
      });

      await emit("map-window-ready");
    })();

    return () => {
      cancelled = true;
      unlisten?.();
      popupRef.current?.remove();
      mapInstanceRef.current?.remove();
      mapInstanceRef.current = null;
    };
  }, [viewState]);

  // 凡例ラベル用の5段階値を計算
  const span = elevRange.max > elevRange.min ? elevRange.max - elevRange.min : 1.0;
  const legendItems = [
    { color: "#d7191c", label: `${elevRange.max.toFixed(2)}m（最高）` },
    { color: "#fdae61", label: `${(elevRange.min + span * 0.75).toFixed(2)}m` },
    { color: "#ffffbf", label: `${(elevRange.min + span * 0.5).toFixed(2)}m` },
    { color: "#abd9e9", label: `${(elevRange.min + span * 0.25).toFixed(2)}m` },
    { color: "#2c7bb6", label: `${elevRange.min.toFixed(2)}m（最低）` },
  ];

  return (
    <div style={{ position: "relative", width: "100vw", height: "100vh", margin: 0, padding: 0 }}>
      <div ref={mapContainerRef} style={{ width: "100vw", height: "100vh", margin: 0, padding: 0 }} />
      <div
        style={{
          position: "absolute",
          bottom: "24px",
          left: "12px",
          background: "rgba(255, 255, 255, 0.9)",
          padding: "10px 14px",
          borderRadius: "6px",
          boxShadow: "0 2px 6px rgba(0,0,0,0.2)",
          fontSize: "12px",
          fontFamily: "sans-serif",
          zIndex: 1,
        }}
      >
        <div style={{ fontWeight: "bold", marginBottom: "6px" }}>標高（m）</div>
        {legendItems.map((item) => (
          <div key={item.label} style={{ display: "flex", alignItems: "center", marginBottom: "3px" }}>
            <span
              style={{
                display: "inline-block",
                width: "14px",
                height: "14px",
                backgroundColor: item.color,
                border: "1px solid #999",
                marginRight: "6px",
              }}
            />
            <span>{item.label}</span>
          </div>
        ))}
      </div>
    </div>
  );
}

export function App() {
  const params = new URLSearchParams(window.location.search);
  const isMapView = params.get("view") === "map";

  return isMapView ? <MapScreen /> : <MainScreen />;
}

export default App;
