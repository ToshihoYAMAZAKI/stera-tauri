import React, { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import type { LandUseRule } from "./App";

export interface TerrainGridData {
  cols: number;
  rows: number;
  origin_x: number;
  origin_y: number;
  cell_size: number;
  elevations: (number | null)[];
  is_water?: boolean[];
}

interface SelectedBuildingInfo {
  id: string;
  category: string;
  landUse: string;
  elevation: number;
  floors: number;
  height: number;
}

interface TerrainPreview3DProps {
  terrain: TerrainGridData | null;
  buildingsGeoJsonStr: string | null;
  terrainColor: string;
  showBuildings: boolean;
  showWireframe: boolean;
  zExaggeration: number;
  enableLandUseColor: boolean;
  includeUnassignedLandUse: boolean;
  landUseRules: LandUseRule[];
}

export const TerrainPreview3D: React.FC<TerrainPreview3DProps> = ({
  terrain,
  buildingsGeoJsonStr,
  terrainColor,
  showBuildings,
  showWireframe,
  zExaggeration,
  enableLandUseColor,
  includeUnassignedLandUse,
  landUseRules,
}) => {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const cameraRef = useRef<THREE.PerspectiveCamera | null>(null);
  const controlsRef = useRef<OrbitControls | null>(null);
  const sceneBoundsRef = useRef<{ center: THREE.Vector3; maxDim: number } | null>(null);

  const [selectedBuilding, setSelectedBuilding] = useState<SelectedBuildingInfo | null>(null);

  // 視点を斜め俯瞰（デフォルト）にリセット
  const handleResetView = () => {
    const cam = cameraRef.current;
    const ctrl = controlsRef.current;
    const bounds = sceneBoundsRef.current;
    if (!cam || !ctrl || !bounds) return;

    const { center, maxDim } = bounds;
    ctrl.target.copy(center);
    cam.position.set(
      center.x - maxDim * 0.72,
      center.y - maxDim * 0.85,
      center.z + maxDim * 0.72
    );
    ctrl.update();
  };

  // 真上（平面図）ビューに切り替え
  const handleTopView = () => {
    const cam = cameraRef.current;
    const ctrl = controlsRef.current;
    const bounds = sceneBoundsRef.current;
    if (!cam || !ctrl || !bounds) return;

    const { center, maxDim } = bounds;
    ctrl.target.copy(center);
    // 真上（Z軸上方向）から見下ろす（OrbitControlsのジンバルロック回避のためYをわずかにずらす）
    cam.position.set(center.x, center.y - 0.01, center.z + maxDim * 1.35);
    ctrl.update();
  };

  // カメラの水平角度を指定方向へ揃える（north: 北(+Y)が画面上 / east: 東(+X)が画面上）
  const handleAlignDirection = (dir: "north" | "east") => {
    const cam = cameraRef.current;
    const ctrl = controlsRef.current;
    const bounds = sceneBoundsRef.current;
    if (!cam || !ctrl || !bounds) return;

    const { center, maxDim } = bounds;
    ctrl.target.copy(center);

    if (dir === "north") {
      // 南側（-Y）から北（+Y）を見上げる斜め俯瞰
      cam.position.set(center.x, center.y - maxDim * 1.05, center.z + maxDim * 0.72);
    } else {
      // 西側（-X）から東（+X）を見上げる斜め俯瞰
      cam.position.set(center.x - maxDim * 1.05, center.y, center.z + maxDim * 0.72);
    }
    ctrl.update();
  };

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    setSelectedBuilding(null);

    const width = container.clientWidth || 640;
    const height = container.clientHeight || 380;

    // 1. シーン・カメラ・レンダラー初期化（Z-UP 座標系）
    const scene = new THREE.Scene();
    scene.background = new THREE.Color("#e9eef2");
    scene.fog = new THREE.FogExp2("#dde7f0", 0.00018);

    const camera = new THREE.PerspectiveCamera(45, width / height, 0.5, 50000);
    camera.up.set(0, 0, 1);
    cameraRef.current = camera;

    const renderer = new THREE.WebGLRenderer({ antialias: true });
    renderer.setSize(width, height);
    renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
    renderer.toneMapping = THREE.ACESFilmicToneMapping;
    renderer.toneMappingExposure = 1.05;
    container.innerHTML = "";
    container.appendChild(renderer.domElement);

    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = true;
    controls.dampingFactor = 0.08;
    controls.maxPolarAngle = Math.PI * 0.495; // 地面の裏側に潜り込まないよう制限
    controls.screenSpacePanning = true;
    controlsRef.current = controls;

    // 2. ライティング（3点照明で凹凸と建物壁面の明暗差を強調）
    const hemiLight = new THREE.HemisphereLight(0xffffff, 0x667788, 0.9);
    hemiLight.position.set(0, 0, 500);
    scene.add(hemiLight);

    const sunLight = new THREE.DirectionalLight(0xfffdf5, 1.05);
    sunLight.position.set(350, -450, 650);
    scene.add(sunLight);

    const fillLight = new THREE.DirectionalLight(0xdbe9ff, 0.35);
    fillLight.position.set(-300, 400, 250);
    scene.add(fillLight);

    // ローカル原点オフセットの基準点
    let originX = terrain ? terrain.origin_x : 0;
    let originY = terrain ? terrain.origin_y : 0;

    const parsedBuildings = buildingsGeoJsonStr ? JSON.parse(buildingsGeoJsonStr) : null;
    if (!terrain && parsedBuildings?.features?.length > 0) {
      const firstCoord = parsedBuildings.features[0]?.geometry?.coordinates?.[0]?.[0];
      if (Array.isArray(firstCoord) && firstCoord.length >= 2) {
        originX = firstCoord[0];
        originY = firstCoord[1];
      }
    }

    const worldGroup = new THREE.Group();
    scene.add(worldGroup);

    // 用途地域ルールのマップ化
    const ruleMap = new Map<string, LandUseRule>();
    for (const r of landUseRules) {
      ruleMap.set(r.name.trim(), r);
    }

    // マテリアルキャッシュ（クリーンアップ時にまとめて破棄）
    const materialCache = new Map<string, THREE.MeshLambertMaterial>();
    const getMaterial = (hexColor: string): THREE.MeshLambertMaterial => {
      const key = hexColor.toLowerCase();
      let mat = materialCache.get(key);
      if (!mat) {
        mat = new THREE.MeshLambertMaterial({ color: new THREE.Color(hexColor) });
        materialCache.set(key, mat);
      }
      return mat;
    };

    // 選択中建物のハイライト用マテリアル
    const highlightMat = new THREE.MeshLambertMaterial({
      color: new THREE.Color("#ff9800"),
      emissive: new THREE.Color("#442200"),
    });

    // 3. 地形メッシュ（陸地 + 水面）の構築
    if (terrain && terrain.cols >= 2 && terrain.rows >= 2) {
      const { cols, rows, cell_size, elevations, is_water } = terrain;
      const positions: number[] = [];
      const landIndices: number[] = [];
      const waterIndices: number[] = [];

      const validElevs = elevations.filter(
        (z): z is number => typeof z === "number" && Number.isFinite(z)
      );
      const fallbackZ = validElevs.length > 0 ? Math.min(...validElevs) : 0;

      for (let r = 0; r < rows; r++) {
        const y = terrain.origin_y - originY + r * cell_size;
        for (let c = 0; c < cols; c++) {
          const x = terrain.origin_x - originX + c * cell_size;
          const rawZ = elevations[r * cols + c];
          const z = typeof rawZ === "number" && Number.isFinite(rawZ) ? rawZ : fallbackZ;
          positions.push(x, y, z * zExaggeration);
        }
      }

      for (let r = 0; r < rows - 1; r++) {
        for (let c = 0; c < cols - 1; c++) {
          const i00 = r * cols + c;
          const i10 = r * cols + (c + 1);
          const i01 = (r + 1) * cols + c;
          const i11 = (r + 1) * cols + (c + 1);

          const w00 = is_water?.[i00] ? 1 : 0;
          const w10 = is_water?.[i10] ? 1 : 0;
          const w01 = is_water?.[i01] ? 1 : 0;
          const w11 = is_water?.[i11] ? 1 : 0;

          if (elevations[i00] != null && elevations[i10] != null && elevations[i01] != null) {
            if (w00 + w10 + w01 >= 2) waterIndices.push(i00, i10, i01);
            else landIndices.push(i00, i10, i01);
          }
          if (elevations[i10] != null && elevations[i11] != null && elevations[i01] != null) {
            if (w10 + w11 + w01 >= 2) waterIndices.push(i10, i11, i01);
            else landIndices.push(i10, i11, i01);
          }
        }
      }

      // 陸地メッシュ
      if (landIndices.length > 0) {
        const landGeo = new THREE.BufferGeometry();
        landGeo.setAttribute("position", new THREE.Float32BufferAttribute(positions, 3));
        landGeo.setIndex(landIndices);
        landGeo.computeVertexNormals();

        const landMat = new THREE.MeshLambertMaterial({
          color: new THREE.Color(terrainColor),
          side: THREE.DoubleSide,
          polygonOffset: true,
          polygonOffsetFactor: 1,
          polygonOffsetUnits: 1,
        });
        worldGroup.add(new THREE.Mesh(landGeo, landMat));

        if (showWireframe) {
          const wireGeo = new THREE.WireframeGeometry(landGeo);
          const wireMat = new THREE.LineBasicMaterial({
            color: 0x223322,
            transparent: true,
            opacity: 0.22,
          });
          worldGroup.add(new THREE.LineSegments(wireGeo, wireMat));
        }
      }

      // 水面メッシュ（水色 #5b9bd5）
      if (waterIndices.length > 0) {
        const waterGeo = new THREE.BufferGeometry();
        waterGeo.setAttribute("position", new THREE.Float32BufferAttribute(positions, 3));
        waterGeo.setIndex(waterIndices);
        waterGeo.computeVertexNormals();

        const waterMat = new THREE.MeshPhongMaterial({
          color: new THREE.Color("#5b9bd5"),
          specular: new THREE.Color("#d9ecff"),
          shininess: 50,
          side: THREE.DoubleSide,
        });
        worldGroup.add(new THREE.Mesh(waterGeo, waterMat));
      }
    }

    // レイキャスト判定用の建物メッシュ一覧
    const buildingMeshes: THREE.Mesh[] = [];

    // 地形の範囲（バウンディングボックス）を算出（別地域の古い建物データを除外するため）
    const terrainBounds = terrain
      ? {
          minX: terrain.origin_x - 50,
          minY: terrain.origin_y - 50,
          maxX: terrain.origin_x + (terrain.cols - 1) * terrain.cell_size + 50,
          maxY: terrain.origin_y + (terrain.rows - 1) * terrain.cell_size + 50,
        }
      : null;

    // 4. 建物メッシュの構築（用途地域フィルタ・色分け・MultiPolygon・中庭穴・クリック属性付与）
    if (showBuildings && parsedBuildings?.features) {
      const edgeMat = new THREE.LineBasicMaterial({
        color: 0x444444,
        transparent: true,
        opacity: 0.32,
      });

      parsedBuildings.features.forEach((feat: any, featIdx: number) => {
        const geom = feat.geometry;
        if (!geom) return;

        const props = feat.properties || {};
        const rawLandUse = typeof props["用途地域"] === "string" ? props["用途地域"].trim() : "";
        const matchedRule = rawLandUse ? ruleMap.get(rawLandUse) : undefined;

        // 用途地域フィルタ判定
        const isAllowed = matchedRule ? matchedRule.enabled : includeUnassignedLandUse;
        if (!isAllowed) return;

        const polyList: number[][][][] =
          geom.type === "Polygon"
            ? [geom.coordinates]
            : geom.type === "MultiPolygon"
            ? geom.coordinates
            : [];
        if (polyList.length === 0) return;

        // 地形データが存在する場合、地形の範囲外にある別地域の古い建物はスキップする
        if (terrainBounds) {
          const firstPt = polyList[0]?.[0]?.[0];
          if (Array.isArray(firstPt) && firstPt.length >= 2) {
            const [bx, by] = firstPt;
            if (
              bx < terrainBounds.minX ||
              bx > terrainBounds.maxX ||
              by < terrainBounds.minY ||
              by > terrainBounds.maxY
            ) {
              return;
            }
          }
        }

        const category = String(props["種別"] ?? props["building_category"] ?? "普通建物");
        const baseZ = Number(props["標高"] ?? props["elevation"] ?? 0) || 0;
        const defaultFloors =
          category.includes("堅ろう") || category.includes("堅牢")
            ? 3
            : category.includes("無壁舎")
            ? 1
            : 2;
        const floors =
          Number(props["階層"] ?? props["階数"] ?? props["floors"] ?? defaultFloors) ||
          defaultFloors;
        const roofH = Number(props["屋上高さ"] ?? props["roof_height"] ?? 0);
        const heightM = roofH > 0 ? roofH : floors * 3.3;

        const baseId = String(props["id"] ?? props["fid"] ?? `bldg_${featIdx}`);
        const quadSuffix = props["quad_id"] != null ? `_q${props["quad_id"]}` : "";
        const buildingId = `${baseId}${quadSuffix}`;

        const info: SelectedBuildingInfo = {
          id: buildingId,
          category,
          landUse: rawLandUse || "未指定",
          elevation: baseZ,
          floors,
          height: heightM,
        };

        // マテリアル色の決定
        let targetHex = "#f5f1e8";
        if (enableLandUseColor && matchedRule) {
          targetHex = matchedRule.color;
        } else if (category.includes("堅ろう") || category.includes("堅牢")) {
          targetHex = "#c7ccd6";
        } else if (category.includes("無壁舎")) {
          targetHex = "#b8d1e0";
        }
        const buildingMat = getMaterial(targetHex);

        for (const rings of polyList) {
          const extRing = rings[0];
          if (!extRing || extRing.length < 3) continue;

          const shape = new THREE.Shape();
          extRing.forEach((pt, idx) => {
            const lx = pt[0] - originX;
            const ly = pt[1] - originY;
            if (idx === 0) shape.moveTo(lx, ly);
            else shape.lineTo(lx, ly);
          });

          for (let h = 1; h < rings.length; h++) {
            const holeRing = rings[h];
            if (holeRing && holeRing.length >= 3) {
              const holePath = new THREE.Path();
              holeRing.forEach((pt, idx) => {
                const lx = pt[0] - originX;
                const ly = pt[1] - originY;
                if (idx === 0) holePath.moveTo(lx, ly);
                else holePath.lineTo(lx, ly);
              });
              shape.holes.push(holePath);
            }
          }

          const extrudeGeo = new THREE.ExtrudeGeometry(shape, {
            depth: heightM * zExaggeration,
            bevelEnabled: false,
          });
          extrudeGeo.translate(0, 0, baseZ * zExaggeration);

          const mesh = new THREE.Mesh(extrudeGeo, buildingMat);
          mesh.userData = {
            buildingInfo: info,
            originalMaterial: buildingMat,
          };
          worldGroup.add(mesh);
          buildingMeshes.push(mesh);

          const edges = new THREE.EdgesGeometry(extrudeGeo, 30);
          worldGroup.add(new THREE.LineSegments(edges, edgeMat));
        }
      });
    }

    // 5. クリック判定（Raycaster）
      const raycaster = new THREE.Raycaster();
      const pointerNdc = new THREE.Vector2();
      let downPos = { x: 0, y: 0 };
      let highlightedMesh: THREE.Mesh | null = null;
      const clearHighlight = () => {
        if (highlightedMesh) {
          highlightedMesh.material = highlightedMesh.userData.originalMaterial;
          highlightedMesh = null;
        }
      };
      const onPointerDown = (e: PointerEvent) => {
        downPos = { x: e.clientX, y: e.clientY };
      };
      const onPointerUp = (e: PointerEvent) => {
        // カメラ回転ドラッグと区別するため、移動距離が5px未満のクリックのみ処理
        const dx = e.clientX - downPos.x;
        const dy = e.clientY - downPos.y;
        if (Math.hypot(dx, dy) >= 5) return;

        const rect = renderer.domElement.getBoundingClientRect();
        pointerNdc.x = ((e.clientX - rect.left) / rect.width) * 2 - 1;
        pointerNdc.y = -((e.clientY - rect.top) / rect.height) * 2 + 1;

        raycaster.setFromCamera(pointerNdc, camera);
        const hits = raycaster.intersectObjects(buildingMeshes, false);

        clearHighlight();

        if (hits.length > 0) {
          const hitMesh = hits[0].object as THREE.Mesh;
          highlightedMesh = hitMesh;
          hitMesh.material = highlightMat;
          setSelectedBuilding(hitMesh.userData.buildingInfo as SelectedBuildingInfo);
        } else {
          setSelectedBuilding(null);
        }
      };
      renderer.domElement.addEventListener("pointerdown", onPointerDown);
      renderer.domElement.addEventListener("pointerup", onPointerUp);

        // 6. シーン全体のバウンディングボックスからカメラ位置を自動調整
    const box = new THREE.Box3().setFromObject(worldGroup);
    if (!box.isEmpty()) {
      const center = box.getCenter(new THREE.Vector3());
      const size = box.getSize(new THREE.Vector3());
      const maxDim = Math.max(size.x, size.y, size.z, 50);

      sceneBoundsRef.current = { center, maxDim };
      controls.target.copy(center);
      camera.position.set(
        center.x - maxDim * 0.72,
        center.y - maxDim * 0.85,
        center.z + maxDim * 0.72
      );
      controls.update();
    }

    // 7. アニメーションループとリサイズ対応
    let animId = 0;
    const animate = () => {
      animId = requestAnimationFrame(animate);
      controls.update();
      renderer.render(scene, camera);
    };
    animate();

    const handleResize = () => {
      if (!container) return;
      const w = container.clientWidth || 640;
      const h = container.clientHeight || 380;
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
      renderer.setSize(w, h);
    };
    window.addEventListener("resize", handleResize);

    return () => {
      cancelAnimationFrame(animId);
      window.removeEventListener("resize", handleResize);
      renderer.domElement.removeEventListener("pointerdown", onPointerDown);
      renderer.domElement.removeEventListener("pointerup", onPointerUp);
      materialCache.forEach((m) => m.dispose());
      highlightMat.dispose();
      controls.dispose();
      renderer.dispose();
    };
  }, [
    terrain,
    buildingsGeoJsonStr,
    terrainColor,
    showBuildings,
    showWireframe,
    zExaggeration,
    enableLandUseColor,
    includeUnassignedLandUse,
    landUseRules,
  ]);

  return (
    <div style={{ position: "relative", width: "100%", height: "400px" }}>
      <div
        ref={containerRef}
        style={{
          width: "100%",
          height: "100%",
          border: "1px solid #bbb",
          borderRadius: "6px",
          overflow: "hidden",
        }}
      />

      {/* 左上: カメラ視点切り替えボタン */}
      <div
        style={{
          position: "absolute",
          top: "10px",
          left: "10px",
          display: "flex",
          gap: "6px",
          zIndex: 10,
        }}
      >
        <button
          type="button"
          onClick={handleResetView}
          style={{
            padding: "4px 10px",
            fontSize: "11px",
            backgroundColor: "rgba(255, 255, 255, 0.9)",
            border: "1px solid #888",
            borderRadius: "4px",
            cursor: "pointer",
            boxShadow: "0 1px 4px rgba(0, 0, 0, 0.15)",
          }}
        >
          斜め俯瞰リセット
        </button>

        <button
          type="button"
          onClick={handleTopView}
          style={{
            padding: "4px 10px",
            fontSize: "11px",
            backgroundColor: "rgba(255, 255, 255, 0.9)",
            border: "1px solid #888",
            borderRadius: "4px",
            cursor: "pointer",
            boxShadow: "0 1px 4px rgba(0, 0, 0, 0.15)",
          }}
        >
          真上ビュー
        </button>
      </div>

      {/* 右下: 北（+Y）・東（+X）視点切り替えボタン */}
      <div
        style={{
          position: "absolute",
          bottom: "10px",
          right: "10px",
          display: "flex",
          gap: "4px",
          zIndex: 10,
        }}
      >
        <button
          type="button"
          onClick={() => handleAlignDirection("north")}
          title="カメラを北向き（+Yが画面上）に揃える"
          style={{
            padding: "4px 8px",
            backgroundColor: "rgba(255, 255, 255, 0.9)",
            border: "1px solid #888",
            borderRadius: "4px",
            fontSize: "11px",
            fontWeight: "bold",
            color: "#333",
            cursor: "pointer",
            boxShadow: "0 1px 4px rgba(0, 0, 0, 0.15)",
          }}
        >
          N（+Y）↑
        </button>

        <button
          type="button"
          onClick={() => handleAlignDirection("east")}
          title="カメラを東向き（+Xが画面上）に揃える"
          style={{
            padding: "4px 8px",
            backgroundColor: "rgba(255, 255, 255, 0.9)",
            border: "1px solid #888",
            borderRadius: "4px",
            fontSize: "11px",
            fontWeight: "bold",
            color: "#333",
            cursor: "pointer",
            boxShadow: "0 1px 4px rgba(0, 0, 0, 0.15)",
          }}
        >
          E（+X）→
        </button>
      </div>

      {/* 右上: クリックした建物の属性ツールチップ */}
      {selectedBuilding && (
        <div
          style={{
            position: "absolute",
            top: "10px",
            right: "10px",
            minWidth: "210px",
            padding: "10px 12px",
            backgroundColor: "rgba(255, 255, 255, 0.95)",
            border: "1px solid #888",
            borderRadius: "6px",
            boxShadow: "0 2px 8px rgba(0, 0, 0, 0.22)",
            fontSize: "12px",
            lineHeight: "1.6",
            color: "#222",
            zIndex: 10,
          }}
        >
          <div
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              borderBottom: "1px solid #ddd",
              paddingBottom: "4px",
              marginBottom: "6px",
              fontWeight: "bold",
            }}
          >
            <span>建物属性</span>
            <button
              type="button"
              onClick={() => setSelectedBuilding(null)}
              style={{
                border: "none",
                background: "transparent",
                cursor: "pointer",
                fontSize: "14px",
                lineHeight: 1,
                color: "#666",
                padding: "0 2px",
              }}
              title="閉じる"
            >
              ×
            </button>
          </div>
          <div>
            <strong>建物ID:</strong> {selectedBuilding.id}
          </div>
          <div>
            <strong>種別:</strong> {selectedBuilding.category}
          </div>
          <div>
            <strong>用途地域:</strong> {selectedBuilding.landUse}
          </div>
          <div>
            <strong>地盤標高:</strong> {selectedBuilding.elevation.toFixed(2)} m
          </div>
          <div>
            <strong>階数 / 高さ:</strong> {selectedBuilding.floors} 階（{selectedBuilding.height.toFixed(1)} m）
          </div>
        </div>
      )}
    </div>
  );
};
